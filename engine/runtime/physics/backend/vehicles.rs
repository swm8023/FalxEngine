//! Raycast suspension for a dynamic chassis. Local +Y is up, +Z is forward.
//! Wheel dimensions are in body-local metres, independent of visual mesh scale.
use super::*;
use rapier3d::control::{DynamicRayCastVehicleController, WheelTuning};

/// One downward suspension ray. A wheel needs no entity or collider of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleWheel {
    pub connection: Vec3,
    pub radius: f32,
    pub rest_length: f32,
    pub travel: f32,
    /// Rapier multiplies the spring and damping coefficients by chassis mass.
    pub stiffness: f32,
    pub compression: f32,
    pub damping: f32,
    pub max_suspension_force: f32,
    pub friction_slip: f32,
    pub powered: bool,
    pub steers: bool,
}

impl Default for VehicleWheel {
    fn default() -> Self {
        Self {
            connection: Vec3::ZERO,
            radius: 0.32,
            rest_length: 0.4,
            travel: 0.3,
            stiffness: 35.,
            compression: 3.5,
            damping: 4.5,
            max_suspension_force: 20_000.,
            friction_slip: 1.5,
            powered: true,
            steers: false,
        }
    }
}

impl VehicleWheel {
    fn valid(&self) -> bool {
        self.connection.is_finite()
            && [
                self.radius,
                self.rest_length,
                self.stiffness,
                self.max_suspension_force,
            ]
            .iter()
            .all(|x| x.is_finite() && *x > 0.)
            && [
                self.travel,
                self.compression,
                self.damping,
                self.friction_slip,
            ]
            .iter()
            .all(|x| x.is_finite() && *x >= 0.)
            && (self.rest_length + self.radius).is_finite()
    }

    fn tuning(&self) -> WheelTuning {
        WheelTuning {
            suspension_stiffness: self.stiffness,
            suspension_compression: self.compression,
            suspension_damping: self.damping,
            max_suspension_travel: self.travel.min(self.rest_length),
            max_suspension_force: self.max_suspension_force,
            friction_slip: self.friction_slip,
            ..Default::default()
        }
    }
}

/// Add to the dynamic chassis together with a RigidBody and optionally VehicleInput.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct RaycastVehicle {
    pub wheels: Vec<VehicleWheel>,
}

impl RaycastVehicle {
    /// All-wheel drive with front steering. The wheel order is front then rear,
    /// and negative X before positive X on each axle.
    pub fn four_wheel(half_track: f32, half_wheelbase: f32) -> Self {
        let mut wheels = Vec::with_capacity(4);
        for z in [half_wheelbase, -half_wheelbase] {
            for x in [-half_track, half_track] {
                wheels.push(VehicleWheel {
                    connection: Vec3::new(x, 0., z),
                    steers: z > 0.,
                    ..VehicleWheel::default()
                });
            }
        }
        Self { wheels }
    }
}

/// Persistent controls. Engine and brake are total forces in N, steering is
/// in radians towards +X. Braking takes precedence over throttle.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct VehicleInput {
    pub engine_force: f32,
    pub brake_force: f32,
    pub steering: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelState {
    pub ground: Option<Entity>,
    pub center: Vec3,
    pub point: Vec3,
    pub normal: Vec3,
    pub suspension_length: f32,
    pub suspension_force: f32,
    pub rotation: f32,
    pub steering: f32,
    pub forward_impulse: f32,
    pub side_impulse: f32,
}

/// World-space wheel telemetry in configuration order. Points and normals
/// belong to the suspension ray sample. Centres follow the committed chassis.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct VehicleState {
    pub tick: u64,
    pub speed: f32,
    pub wheels: Vec<WheelState>,
}

pub(super) struct Vehicle {
    spec: RaycastVehicle,
    controller: DynamicRayCastVehicleController,
    powered: usize,
}

impl Vehicle {
    fn new(body: rp::RigidBodyHandle, spec: &RaycastVehicle) -> Self {
        let mut controller = DynamicRayCastVehicleController::new(body);
        controller.index_forward_axis = 2;
        controller.index_up_axis = 1;
        for w in &spec.wheels {
            // Rapier constructs the rolling direction as normal cross axle.
            controller.add_wheel(
                w.connection,
                -Vec3::Y,
                -Vec3::X,
                w.rest_length,
                w.radius,
                &w.tuning(),
            );
        }
        let powered = spec.wheels.iter().filter(|w| w.powered).count();
        Self {
            spec: spec.clone(),
            controller,
            powered,
        }
    }

    fn controls(&mut self, input: VehicleInput, dt: f32) {
        let finite = |x: f32| if x.is_finite() { x } else { 0. };
        let steer =
            finite(input.steering).clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
        let brake = finite(input.brake_force).max(0.) * dt / self.spec.wheels.len() as f32;
        let drive = finite(input.engine_force) / self.powered.max(1) as f32;
        for (wheel, spec) in self
            .controller
            .wheels_mut()
            .iter_mut()
            .zip(&self.spec.wheels)
        {
            wheel.steering = if spec.steers { steer } else { 0. };
            wheel.engine_force = if spec.powered && brake == 0. {
                drive
            } else {
                0.
            };
            wheel.brake = brake;
        }
    }
}

impl Simulation {
    pub(super) fn sync_vehicles(
        &mut self,
        ecs: &mut EcsWorld,
        query: &mut QueryState<(Entity, &'static RaycastVehicle)>,
    ) {
        let mut wake = |handle| {
            if let Some(body) = self.sim.bodies.get_mut(handle) {
                self.stats.sleeping -= body.is_sleeping() as usize;
                body.wake_up(true);
            }
        };
        self.vehicles.retain(|&entity, vehicle| {
            let keep = self
                .objects
                .get(&entity)
                .is_some_and(|obj| obj.body == vehicle.controller.chassis)
                && ecs.get::<RaycastVehicle>(entity) == Some(&vehicle.spec);
            if !keep {
                wake(vehicle.controller.chassis);
                if let Ok(mut row) = ecs.get_entity_mut(entity) {
                    row.remove::<VehicleState>();
                }
            } else if let Some(mut state) = ecs.get_mut::<VehicleState>(entity) {
                // Ray contacts aren't Rapier island edges. Losing a support
                // must also wake a sleeping chassis when the road unloads.
                for (i, wheel) in vehicle.controller.wheels().iter().enumerate() {
                    if let Some(h) = wheel.raycast_info().ground_object
                        && !self.sim.colliders.contains(h)
                        && state.wheels.get(i).is_some_and(|w| w.ground.is_some())
                    {
                        let sample = &mut state.wheels[i];
                        sample.ground = None;
                        sample.suspension_force = 0.;
                        sample.forward_impulse = 0.;
                        sample.side_impulse = 0.;
                        wake(vehicle.controller.chassis);
                    }
                }
            }
            keep
        });
        for (entity, spec) in query.iter(ecs) {
            if self.vehicles.contains_key(&entity) {
                continue;
            }
            let Some(object) = self.objects.get(&entity) else {
                continue;
            };
            if object.spec.body.kind != BodyKind::Dynamic
                || spec.wheels.is_empty()
                || !spec.wheels.iter().all(VehicleWheel::valid)
            {
                continue;
            }
            wake(object.body);
            self.vehicles
                .insert(entity, Vehicle::new(object.body, spec));
        }
        self.stats.vehicles = self.vehicles.len();
        self.stats.wheels = self.vehicles.values().map(|v| v.spec.wheels.len()).sum();
    }

    pub(super) fn drive_vehicles(&mut self, ecs: &EcsWorld, dt: f32) {
        for (&entity, vehicle) in &mut self.vehicles {
            let body = vehicle.controller.chassis;
            let input = ecs.get::<VehicleInput>(entity).copied().unwrap_or_default();
            vehicle.controls(input, dt);
            if vehicle
                .controller
                .wheels()
                .iter()
                .any(|w| w.engine_force != 0.)
            {
                // The controller itself only explicitly wakes forward drive.
                self.sim.bodies[body].wake_up(true);
            }
            let collider = self.objects[&entity].spec.collider.unwrap_or_default();
            let filter = rp::QueryFilter::new()
                .exclude_sensors()
                .exclude_rigid_body(body)
                .groups(query::groups(collider.layer, collider.mask));
            vehicle.controller.update_vehicle(
                dt,
                rp::QueryPipelineMut {
                    dispatcher: self.sim.narrow_phase.query_dispatcher(),
                    bvh: &self.query_bvh,
                    bodies: &mut self.sim.bodies,
                    colliders: &mut self.sim.colliders,
                    filter,
                },
            );
            // Suspension impulses are applied with wake_up=false. A resting
            // chassis must not accumulate them while its island is asleep.
            if self.sim.bodies[body].is_sleeping() {
                let unchanged = ecs.get::<VehicleState>(entity).is_some_and(|state| {
                    state.wheels.len() == vehicle.controller.wheels().len()
                        && state.wheels.iter().zip(vehicle.controller.wheels()).all(
                            |(old, wheel)| {
                                let ray = wheel.raycast_info();
                                old.ground
                                    == ray.ground_object.map(|h| owner(&self.sim.colliders[h]))
                                    && old.point.abs_diff_eq(ray.contact_point_ws, 1.0e-5)
                                    && old.normal.abs_diff_eq(ray.contact_normal_ws, 1.0e-5)
                            },
                        )
                });
                if unchanged {
                    self.sim.bodies[body].sleep();
                } else {
                    self.sim.bodies[body].wake_up(true);
                }
            }
        }
    }

    pub(super) fn publish_vehicles(&self, ecs: &mut EcsWorld, tick: u64) {
        for (&entity, v) in &self.vehicles {
            let Ok(mut row) = ecs.get_entity_mut(entity) else {
                continue;
            };
            let mut sample = row.entry::<VehicleState>().or_default().into_mut();
            let body = &self.sim.bodies[v.controller.chassis];
            sample.tick = tick;
            sample.speed = body.linvel().dot(body.position().rotation * Vec3::Z);
            sample.wheels.clear();
            for wheel in v.controller.wheels() {
                let ray = wheel.raycast_info();
                let ground = ray
                    .ground_object
                    .and_then(|h| self.sim.colliders.get(h))
                    .map(owner);
                sample.wheels.push(WheelState {
                    ground,
                    center: *body.position()
                        * (wheel.chassis_connection_point_cs
                            + wheel.direction_cs * ray.suspension_length),
                    point: ray.contact_point_ws,
                    normal: ray.contact_normal_ws,
                    suspension_length: ray.suspension_length,
                    suspension_force: wheel.wheel_suspension_force.min(wheel.max_suspension_force),
                    rotation: wheel.rotation,
                    steering: wheel.steering,
                    forward_impulse: wheel.forward_impulse,
                    side_impulse: wheel.side_impulse,
                });
            }
        }
    }
}
