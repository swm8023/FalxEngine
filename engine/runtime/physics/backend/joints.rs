//! Attach a joint to its own entity or either endpoint. Its lifetime follows all three.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointKind {
    Fixed,
    Spherical,
    Revolute {
        axis: Vec3,
        limits: Option<[f32; 2]>,
    },
    Prismatic {
        axis: Vec3,
        limits: Option<[f32; 2]>,
    },
    Rope {
        max_length: f32,
    },
    Spring {
        rest_length: f32,
        stiffness: f32,
        damping: f32,
    },
}

/// Optional drive on the joint entity. Hinge targets use radians, slider
/// targets use metres. Maximum effort is in Nm or N respectively.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct JointMotor {
    pub target_position: f32,
    pub target_velocity: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub max_force: f32,
}

impl JointMotor {
    pub fn velocity(target_velocity: f32, damping: f32, max_force: f32) -> Self {
        Self {
            target_position: 0.,
            target_velocity,
            stiffness: 0.,
            damping,
            max_force,
        }
    }

    pub fn position(target_position: f32, stiffness: f32, damping: f32, max_force: f32) -> Self {
        Self {
            target_position,
            target_velocity: 0.,
            stiffness,
            damping,
            max_force,
        }
    }

    fn valid(&self) -> bool {
        self.target_position.is_finite()
            && self.target_velocity.is_finite()
            && [self.stiffness, self.damping, self.max_force]
                .iter()
                .all(|v| v.is_finite() && *v >= 0.)
            && (self.stiffness > 0. || self.damping > 0.)
            && self.max_force > 0.
    }
}

/// Exceeding either threshold removes only the PhysicsJoint component.
/// Reinsert the original joint to repair it. Infinity disables a threshold.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct BreakableJoint {
    pub max_force: f32,
    pub max_torque: f32,
}

impl Default for BreakableJoint {
    fn default() -> Self {
        Self {
            max_force: f32::INFINITY,
            max_torque: f32::INFINITY,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointBreakEvent {
    pub world: WorldInstanceId,
    pub tick: u64,
    pub joint: Entity,
    pub a: Entity,
    pub b: Entity,
    pub point: Vec3,
    /// Magnitudes estimated from the final solver substep, in N and Nm.
    pub force: f32,
    pub torque: f32,
}

pub fn joint_break_events(ecs: &EcsWorld) -> &[JointBreakEvent] {
    backend(ecs).map_or(&[], |backend| &backend.breaks)
}

fn drive_axis(kind: JointKind) -> Option<rp::JointAxis> {
    match kind {
        JointKind::Revolute { .. } => Some(rp::JointAxis::AngX),
        JointKind::Prismatic { .. } => Some(rp::JointAxis::LinX),
        _ => None,
    }
}

fn update_drive(data: &mut rp::GenericJoint, axis: rp::JointAxis, motor: Option<JointMotor>) {
    if let Some(m) = motor {
        data.set_motor(
            axis,
            m.target_position,
            m.target_velocity,
            m.stiffness,
            m.damping,
        )
        .set_motor_model(axis, rp::MotorModel::ForceBased)
        .set_motor_max_force(axis, m.max_force);
    } else {
        data.motor_axes.remove(axis.into());
        data.motors[axis as usize] = rp::JointMotor::default();
    }
}

/// Anchors and the common axis are in body-local metres. Hinge limits use radians.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct PhysicsJoint {
    pub a: Entity,
    pub b: Entity,
    pub kind: JointKind,
    pub anchor_a: Vec3,
    pub anchor_b: Vec3,
    pub contacts_enabled: bool,
}

impl PhysicsJoint {
    pub fn new(a: Entity, b: Entity, kind: JointKind) -> Self {
        Self {
            a,
            b,
            kind,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::ZERO,
            contacts_enabled: false,
        }
    }

    fn build(self) -> Option<rp::GenericJoint> {
        if self.a == self.b || !self.anchor_a.is_finite() || !self.anchor_b.is_finite() {
            return None;
        }
        let mut joint: rp::GenericJoint = match self.kind {
            JointKind::Fixed => rp::FixedJoint::new().into(),
            JointKind::Spherical => rp::SphericalJoint::new().into(),
            JointKind::Revolute { axis, limits } | JointKind::Prismatic { axis, limits } => {
                let axis = axis.try_normalize()?;
                let (mut joint, limit_axis): (rp::GenericJoint, _) = match self.kind {
                    JointKind::Revolute { .. } => {
                        (rp::RevoluteJoint::new(axis).into(), rp::JointAxis::AngX)
                    }
                    _ => (rp::PrismaticJoint::new(axis).into(), rp::JointAxis::LinX),
                };
                if let Some([min, max]) = limits {
                    if !min.is_finite() || !max.is_finite() || min > max {
                        return None;
                    }
                    joint.set_limits(limit_axis, [min, max]);
                }
                joint
            }
            JointKind::Rope { max_length } if max_length.is_finite() && max_length > 0. => {
                rp::RopeJoint::new(max_length).into()
            }
            JointKind::Spring {
                rest_length,
                stiffness,
                damping,
            } if [rest_length, stiffness, damping]
                .iter()
                .all(|x| x.is_finite() && *x >= 0.) =>
            {
                rp::SpringJoint::new(rest_length, stiffness, damping).into()
            }
            _ => return None,
        };
        joint
            .set_local_anchor1(self.anchor_a)
            .set_local_anchor2(self.anchor_b)
            .set_contacts_enabled(self.contacts_enabled);
        Some(joint)
    }
}

pub(super) struct Binding {
    spec: PhysicsJoint,
    handle: rp::ImpulseJointHandle,
    motor: Option<JointMotor>,
}

impl Simulation {
    pub(super) fn sync_joints(
        &mut self,
        ecs: &EcsWorld,
        query: &mut QueryState<(Entity, &'static PhysicsJoint)>,
    ) {
        self.joints.retain(|&entity, binding| {
            if !self.sim.impulse_joints.contains(binding.handle) {
                // Rapier already removed the joint along with an endpoint.
                return false;
            }
            if !query
                .get(ecs, entity)
                .is_ok_and(|(_, spec)| *spec == binding.spec)
                || !streaming::active(ecs, entity)
            {
                self.sim.remove_impulse_joint(binding.handle);
                return false;
            }
            true
        });
        for (entity, &spec) in query.iter(ecs) {
            if !streaming::active(ecs, entity) {
                continue;
            }
            let axis = drive_axis(spec.kind);
            let motor = axis
                .and_then(|_| ecs.get::<JointMotor>(entity).copied())
                .filter(JointMotor::valid);
            if let Some(binding) = self.joints.get_mut(&entity) {
                if let Some(axis) = axis
                    && motor != binding.motor
                {
                    let joint = self
                        .sim
                        .impulse_joints
                        .get_mut(binding.handle, true)
                        .unwrap();
                    update_drive(&mut joint.data, axis, motor);
                    binding.motor = motor;
                }
                continue;
            }
            let (Some(a), Some(b)) = (self.objects.get(&spec.a), self.objects.get(&spec.b)) else {
                continue;
            };
            let Some(mut joint) = spec.build() else {
                continue;
            };
            if let Some(axis) = axis {
                update_drive(&mut joint, axis, motor);
            }
            let handle = self.sim.insert_impulse_joint(a.body, b.body, joint);
            self.joints.insert(
                entity,
                Binding {
                    spec,
                    handle,
                    motor,
                },
            );
        }
        self.stats.joints = self.joints.len();
    }

    pub(super) fn break_joints(
        &mut self,
        ecs: &mut EcsWorld,
        tick: u64,
        out: &mut Vec<JointBreakEvent>,
    ) {
        out.clear();
        let params = &self.sim.integration_parameters;
        // Rapier writes only the last substep's constraint impulses. Locked
        // axes, limits and motors have independent signed writeback slots.
        let inv_dt = params.num_solver_iterations as f32 / params.dt;
        for (&entity, binding) in &self.joints {
            let Some(limit) = ecs.get::<BreakableJoint>(entity) else {
                continue;
            };
            let Some(joint) = self.sim.impulse_joints.get(binding.handle) else {
                continue;
            };
            let a = &self.sim.bodies[joint.body1()];
            let b = &self.sim.bodies[joint.body2()];
            if !(a.is_dynamic() && !a.is_sleeping() || b.is_dynamic() && !b.is_sleeping()) {
                continue;
            }
            let mut impulse = joint.impulses;
            for (i, value) in impulse.iter_mut().enumerate() {
                *value += joint.data.limits[i].impulse + joint.data.motors[i].impulse;
            }
            let [x, y, z, rx, ry, rz] = impulse;
            let force = Vec3::new(x, y, z).length() * inv_dt;
            let torque = Vec3::new(rx, ry, rz).length() * inv_dt;
            if (limit.max_force >= 0. && force > limit.max_force)
                || (limit.max_torque >= 0. && torque > limit.max_torque)
            {
                let spec = binding.spec;
                let point = (*a.position() * spec.anchor_a + *b.position() * spec.anchor_b) * 0.5;
                out.push(JointBreakEvent {
                    world: self.world,
                    tick,
                    joint: entity,
                    a: spec.a,
                    b: spec.b,
                    point,
                    force,
                    torque,
                });
            }
        }
        for event in out.iter() {
            let binding = self.joints.remove(&event.joint).unwrap();
            self.sim.remove_impulse_joint(binding.handle);
            if let Ok(mut row) = ecs.get_entity_mut(event.joint) {
                row.remove::<PhysicsJoint>();
            }
        }
        self.stats.joints = self.joints.len();
        self.stats.broken_joints = out.len();
    }
}
