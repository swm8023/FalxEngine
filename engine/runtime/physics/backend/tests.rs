use super::*;
use crate::{
    animation::{Motion, MovementBounds},
    ecs::ChildOf,
    physics::{begin_step, end_step},
    scene::LevelActivity,
};

const DT: f32 = 1. / 60.;

fn pose(x: f32, y: f32, z: f32) -> Pose {
    Pose {
        translation: [x, y, z],
        ..Default::default()
    }
}

fn fixed(ecs: &mut EcsWorld, tick: u64) {
    begin_step(ecs, tick, DT);
    end_step(ecs, tick, DT);
}

fn floor(ecs: &mut EcsWorld) -> Entity {
    ecs.spawn((
        pose(0., -0.5, 0.),
        Collider {
            size: [20., 1., 20.],
            ..Default::default()
        },
    ))
    .id()
}

fn position(ecs: &EcsWorld, entity: Entity) -> Vec3 {
    Vec3::from(ecs.get::<Pose>(entity).unwrap().translation)
}

fn unweighted() -> RigidBody {
    RigidBody {
        gravity_scale: 0.,
        ..Default::default()
    }
}

fn constraint_fixture(kind: JointKind) -> (EcsWorld, Entity, Entity) {
    let mut ecs = EcsWorld::new();
    let anchor = ecs
        .spawn((
            Pose::default(),
            RigidBody {
                kind: BodyKind::Static,
                ..Default::default()
            },
        ))
        .id();
    let actor = ecs
        .spawn((Pose::default(), unweighted(), Collider::default()))
        .id();
    let joint = ecs.spawn(PhysicsJoint::new(anchor, actor, kind)).id();
    (ecs, actor, joint)
}

#[test]
fn slider_drive_tracks_a_position_and_can_reverse_in_place() {
    let (mut ecs, actor, joint) = constraint_fixture(JointKind::Prismatic {
        axis: Vec3::X,
        limits: Some([-1., 1.]),
    });
    ecs.entity_mut(joint)
        .insert(JointMotor::position(0.5, 100., 20., 100.));
    for i in 1..=90 {
        fixed(&mut ecs, i);
    }
    assert!(
        (position(&ecs, actor).x - 0.5).abs() < 0.03,
        "{:?}",
        position(&ecs, actor)
    );
    ecs.entity_mut(joint)
        .insert(JointMotor::velocity(-2., 30., 100.));
    for i in 91..=110 {
        fixed(&mut ecs, i);
    }
    assert!(position(&ecs, actor).x < 0.2);
    assert!(ecs.get::<Velocity>(actor).unwrap().linear[0] < -1.);
    ecs.entity_mut(joint).remove::<JointMotor>();
    ecs.entity_mut(actor).insert(Velocity::default());
    let at_rest = position(&ecs, actor);
    for i in 111..=125 {
        fixed(&mut ecs, i);
    }
    assert!(position(&ecs, actor).abs_diff_eq(at_rest, 1.0e-3));
    assert_eq!(stats(&ecs).joints, 1);
}

#[test]
fn disabled_joint_rebinds_without_replaying_a_removed_or_invalid_drive() {
    use crate::ecs::entity_disabling::Disabled;

    let (mut ecs, actor, joint) = constraint_fixture(JointKind::Prismatic {
        axis: Vec3::X,
        limits: None,
    });
    ecs.entity_mut(joint)
        .insert(JointMotor::velocity(2., 25., 30.));
    fixed(&mut ecs, 1);
    assert!(ecs.get::<Velocity>(actor).unwrap().linear[0] > 0.);
    ecs.entity_mut(joint).insert(Disabled);
    sync(&mut ecs);
    assert_eq!(stats(&ecs).joints, 0);
    assert!(joint_break_events(&ecs).is_empty());
    ecs.entity_mut(joint).remove::<Disabled>();
    ecs.entity_mut(joint)
        .insert(JointMotor::velocity(f32::NAN, 25., 30.));
    ecs.entity_mut(actor).insert(Velocity::default());
    let p = position(&ecs, actor);
    fixed(&mut ecs, 2);
    assert_eq!(stats(&ecs).joints, 1);
    assert!(position(&ecs, actor).abs_diff_eq(p, 1.0e-5));
}

#[test]
fn hinge_motor_torque_breaks_once_without_destroying_endpoints() {
    let (mut ecs, actor, joint) = constraint_fixture(JointKind::Revolute {
        axis: Vec3::Y,
        limits: None,
    });
    ecs.entity_mut(joint)
        .insert(JointMotor::velocity(4., 8., 5.));
    for i in 1..=15 {
        fixed(&mut ecs, i);
    }
    assert!(ecs.get::<Velocity>(actor).unwrap().angular[1].abs() > 1.);
    ecs.entity_mut(joint).insert((
        JointMotor::velocity(-4., 8., 5.),
        BreakableJoint {
            max_torque: 0.1,
            ..Default::default()
        },
    ));
    fixed(&mut ecs, 16);
    let [event] = joint_break_events(&ecs) else {
        panic!("missing torque break")
    };
    assert_eq!((event.tick, event.joint, event.b), (16, joint, actor));
    assert_eq!(event.world, ecs.resource::<PhysicsInstance>().0);
    assert!(event.torque > 0.1 && event.torque <= 5.01, "{event:?}");
    assert!(event.point.is_finite());
    assert!(ecs.get::<RigidBody>(event.a).is_some());
    assert!(ecs.get::<RigidBody>(event.b).is_some());
    assert!(ecs.get::<PhysicsJoint>(joint).is_none());
    assert_eq!(stats(&ecs).broken_joints, 1);
    assert_eq!(stats(&ecs).joints, 0);
    fixed(&mut ecs, 17);
    assert!(joint_break_events(&ecs).is_empty());
    assert_eq!(stats(&ecs).joints, 0);
}

#[test]
fn fixed_joint_break_force_is_independent_of_timestep_and_allows_repair() {
    for dt in [DT, DT * 0.5] {
        let (mut ecs, actor, joint) = constraint_fixture(JointKind::Fixed);
        let spec = *ecs.get::<PhysicsJoint>(joint).unwrap();
        ecs.entity_mut(joint).insert(BreakableJoint {
            max_force: 50.,
            ..Default::default()
        });
        for (tick, force) in [(1, 10.), (2, 200.)] {
            assert!(apply_force(&mut ecs, actor, Vec3::X * force));
            begin_step(&mut ecs, tick, dt);
            end_step(&mut ecs, tick, dt);
            if tick == 1 {
                assert!(joint_break_events(&ecs).is_empty());
            }
        }
        let [event] = joint_break_events(&ecs) else {
            panic!("missing force break")
        };
        assert!(event.force > 50. && event.torque < 0.01, "{event:?}");
        assert_eq!(event.joint, joint);
        sync(&mut ecs);
        assert_eq!(stats(&ecs).joints, 0);
        assert_eq!(joint_break_events(&ecs).len(), 1);
        ecs.entity_mut(joint).insert(spec);
        fixed(&mut ecs, 3);
        assert_eq!(stats(&ecs).joints, 1);
        assert!(joint_break_events(&ecs).is_empty());
        ecs.despawn(actor);
        fixed(&mut ecs, 4);
        assert_eq!(stats(&ecs).joints, 0);
        assert!(joint_break_events(&ecs).is_empty());
    }
}

#[test]
fn raycast_vehicle_drives_steers_brakes_and_loses_traction_in_air() {
    let mut ecs = EcsWorld::new();
    let ground = floor(&mut ecs);
    // The sensor and the layer-2 slab are both closer than the road.
    for (sensor, layer) in [(true, 1), (false, 2)] {
        ecs.spawn((
            pose(0., 0.2, 0.),
            Collider {
                size: [10., 0.05, 10.],
                sensor,
                layer,
                ..Default::default()
            },
        ));
    }
    let car = ecs
        .spawn((
            pose(0., 0.65, 0.),
            RigidBody {
                mass: 900.,
                lock_rotation: true,
                ..Default::default()
            },
            Collider {
                size: [1.8, 0.4, 3.2],
                mask: 1,
                ..Default::default()
            },
            RaycastVehicle::four_wheel(0.7, 1.2),
            VehicleInput {
                engine_force: 1800.,
                ..Default::default()
            },
        ))
        .id();
    for i in 1..=30 {
        fixed(&mut ecs, i);
    }
    let sample = ecs.get::<VehicleState>(car).unwrap();
    assert_eq!((sample.tick, sample.wheels.len()), (30, 4));
    assert_eq!(stats(&ecs).vehicles, 1);
    assert_eq!(stats(&ecs).wheels, 4);
    assert!(
        sample.speed > 0.5 && position(&ecs, car).z > 0.1,
        "{sample:?}"
    );
    assert!(sample.wheels.iter().all(|w| w.ground == Some(ground)
        && w.rotation > 0.
        && w.suspension_force > 0.
        && w.forward_impulse > 0.
        && w.center.is_finite()
        && w.normal.y > 0.99));
    ecs.get_mut::<VehicleInput>(car).unwrap().steering = 0.2;
    fixed(&mut ecs, 31);
    let sample = ecs.get::<VehicleState>(car).unwrap();
    assert_eq!(sample.wheels[0].steering, 0.2);
    assert_eq!(sample.wheels[2].steering, 0.);
    assert!(ecs.get::<Velocity>(car).unwrap().linear[0] > 0.);
    let speed = sample.speed;
    ecs.entity_mut(car).insert(VehicleInput {
        brake_force: 5000.,
        ..Default::default()
    });
    fixed(&mut ecs, 32);
    let braking_impulse: f32 = ecs
        .get::<VehicleState>(car)
        .unwrap()
        .wheels
        .iter()
        .map(|w| w.forward_impulse)
        .sum();
    assert!(
        (braking_impulse + 5000. * DT).abs() < 1.0e-3,
        "{braking_impulse}"
    );
    for i in 33..=46 {
        fixed(&mut ecs, i);
    }
    assert!(ecs.get::<VehicleState>(car).unwrap().speed.abs() < speed * 0.5);
    ecs.despawn(ground);
    sync(&mut ecs);
    assert!(
        ecs.get::<VehicleState>(car)
            .unwrap()
            .wheels
            .iter()
            .all(|w| w.ground.is_none() && w.suspension_force == 0. && w.forward_impulse == 0.)
    );
    ecs.entity_mut(car).insert(VehicleInput {
        engine_force: 5000.,
        ..Default::default()
    });
    fixed(&mut ecs, 47);
    assert!(
        ecs.get::<VehicleState>(car)
            .unwrap()
            .wheels
            .iter()
            .all(|w| w.ground.is_none() && w.suspension_force == 0. && w.forward_impulse == 0.)
    );
    ecs.entity_mut(car).remove::<RaycastVehicle>();
    sync(&mut ecs);
    assert_eq!(stats(&ecs).vehicles, 0);
    assert!(ecs.get::<VehicleState>(car).is_none());
}

#[test]
fn sleeping_vehicle_wakes_when_the_road_unloads_even_without_a_step() {
    let mut ecs = EcsWorld::new();
    let road = floor(&mut ecs);
    let car = ecs
        .spawn((
            pose(0., 0.65, 0.),
            RigidBody::default(),
            Collider::default(),
            RaycastVehicle::four_wheel(0.6, 1.),
        ))
        .id();
    fixed(&mut ecs, 1);
    assert!(
        ecs.get::<VehicleState>(car)
            .unwrap()
            .wheels
            .iter()
            .all(|w| w.ground == Some(road))
    );
    {
        let mut state = backend(&ecs).unwrap().state.write().unwrap();
        let handle = state.objects[&car].body;
        state.sim.bodies[handle].sleep();
    }
    sync(&mut ecs);
    assert_eq!(stats(&ecs).sleeping, 1);
    ecs.despawn(road);
    sync(&mut ecs);
    assert_eq!(stats(&ecs).sleeping, 0);
    assert!(
        ecs.get::<VehicleState>(car)
            .unwrap()
            .wheels
            .iter()
            .all(|w| w.ground.is_none())
    );
    fixed(&mut ecs, 2);
    assert!(ecs.get::<Velocity>(car).unwrap().linear[1] < 0.);
}

#[test]
fn wheel_edits_reject_invalid_values_and_rebind_on_chassis_replacement() {
    let mut ecs = EcsWorld::new();
    floor(&mut ecs);
    let car = ecs
        .spawn((
            pose(0., 0.65, 0.),
            RigidBody::default(),
            Collider::default(),
            RaycastVehicle::four_wheel(0.6, 1.),
            LevelActivity(true),
        ))
        .id();
    fixed(&mut ecs, 1);
    ecs.get_mut::<RaycastVehicle>(car).unwrap().wheels[0].radius = -1.;
    sync(&mut ecs);
    assert_eq!(stats(&ecs).vehicles, 0);
    assert!(ecs.get::<VehicleState>(car).is_none());
    ecs.get_mut::<RaycastVehicle>(car).unwrap().wheels[0].radius = 0.32;
    ecs.get_mut::<RigidBody>(car).unwrap().mass = 600.;
    fixed(&mut ecs, 2);
    assert_eq!(stats(&ecs).vehicles, 1);
    assert_eq!(ecs.get::<VehicleState>(car).unwrap().tick, 2);
    ecs.get_mut::<LevelActivity>(car).unwrap().0 = false;
    streaming::StreamingActivitySystem(&mut ecs);
    sync(&mut ecs);
    assert_eq!(stats(&ecs).wheels, 0);
    assert!(ecs.get::<VehicleState>(car).is_none());
    ecs.despawn(car);
    sync(&mut ecs);
    assert_eq!(stats(&ecs).bodies, 1);
}

#[test]
fn bulk_moves_sparse_teleports_and_unloads_keep_one_query_leaf_per_collider() {
    let mut ecs = EcsWorld::new();
    let actors: Vec<_> = (0..64)
        .map(|i| {
            ecs.spawn((
                pose(2. * i as f32, 0., 0.),
                unweighted(),
                Collider::default(),
                Velocity {
                    linear: [0., 0., 60.],
                    ..Default::default()
                },
            ))
            .id()
        })
        .collect();
    fixed(&mut ecs, 1);
    for (i, &actor) in actors.iter().enumerate() {
        let origin = Vec3::X * (2. * i as f32);
        assert!(overlap_sphere(&ecs, origin, 0.1, Default::default()).is_empty());
        assert_eq!(
            overlap_sphere(&ecs, origin + Vec3::Z, 0.1, Default::default()),
            [actor]
        );
    }
    for i in 0..40 {
        let p = Vec3::new(-100. - i as f32, 10., 0.);
        ecs.get_mut::<Pose>(actors[0]).unwrap().translation = p.to_array();
        sync(&mut ecs);
        assert_eq!(
            overlap_sphere(&ecs, p, 0.1, Default::default()),
            [actors[0]]
        );
        assert_eq!(
            read(&ecs).unwrap().query_bvh.leaf_count() as usize,
            actors.len()
        );
    }
    for actor in actors {
        ecs.despawn(actor);
    }
    sync(&mut ecs);
    let state = read(&ecs).unwrap();
    assert_eq!(state.query_bvh.leaf_count(), 0);
    assert_eq!(state.sim.bodies.len(), 0);
    assert_eq!(state.sim.colliders.len(), 0);
}

#[test]
fn ccd_keeps_both_edges_of_a_single_tick_trigger_crossing() {
    let mut ecs = EcsWorld::new();
    let sensor = ecs
        .spawn((
            Pose::default(),
            Collider {
                sensor: true,
                size: [0.05, 2., 2.],
                ..Default::default()
            },
        ))
        .id();
    let bullet = ecs
        .spawn((
            pose(-2., 0., 0.),
            RigidBody {
                ccd: true,
                ..unweighted()
            },
            Collider {
                shape: ColliderShape::Sphere,
                radius: 0.1,
                ..Default::default()
            },
            Velocity {
                linear: [240., 0., 0.],
                ..Default::default()
            },
        ))
        .id();
    fixed(&mut ecs, 1);
    assert!(position(&ecs, bullet).x > 1.9);
    assert_eq!(stats(&ecs).intersections, 0);
    let [enter, exit] = events(&ecs) else {
        panic!("expected a complete CCD crossing, got {:?}", events(&ecs))
    };
    assert_eq!(enter.phase, PhysicsEventPhase::Enter);
    assert_eq!(exit.phase, PhysicsEventPhase::Exit);
    assert_eq!((enter.a, enter.b), (exit.a, exit.b));
    assert!([enter.a, enter.b].contains(&sensor));
    fixed(&mut ecs, 2);
    assert!(events(&ecs).is_empty());
}

#[test]
fn scaled_shapes_refresh_offsets_and_retire_invalid_edits() {
    let mut ecs = EcsWorld::new();
    let actor = ecs
        .spawn((
            Pose {
                scale: [2., 3., 1.],
                ..Pose::default()
            },
            Collider {
                shape: ColliderShape::Cylinder,
                radius: 0.5,
                half_height: 0.5,
                offset: [2., 0., 0.],
                ..Default::default()
            },
        ))
        .id();
    sync(&mut ecs);
    let probe = |ecs: &EcsWorld| {
        raycast(
            ecs,
            Vec3::new(4., 4., 0.),
            Vec3::NEG_Y,
            10.,
            Default::default(),
        )
    };
    let hit = probe(&ecs).unwrap();
    assert_eq!(hit.entity, actor);
    assert!((hit.distance - 2.5).abs() < 1.0e-4);
    ecs.get_mut::<Collider>(actor).unwrap().shape = ColliderShape::Capsule;
    sync(&mut ecs);
    assert!((probe(&ecs).unwrap().distance - 1.5).abs() < 1.0e-4);
    ecs.get_mut::<Collider>(actor).unwrap().radius = f32::NAN;
    sync(&mut ecs);
    assert_eq!(stats(&ecs).skipped, 1);
    assert!(probe(&ecs).is_none());
    ecs.entity_mut(actor).insert(Collider::default());
    sync(&mut ecs);
    assert_eq!(stats(&ecs).skipped, 0);
    assert_eq!(stats(&ecs).bodies, 1);
    assert!(probe(&ecs).is_none());
}

#[test]
fn motor_removal_keeps_the_explicit_collider_and_drops_runtime_state() {
    let mut ecs = EcsWorld::new();
    let actor = ecs
        .spawn((
            Pose::default(),
            CharacterMotor::default(),
            Collider::default(),
        ))
        .id();
    fixed(&mut ecs, 1);
    assert!(ecs.get::<MotorState>(actor).is_some());
    ecs.entity_mut(actor).remove::<CharacterMotor>();
    sync(&mut ecs);
    assert_eq!(stats(&ecs).motors, 0);
    assert_eq!(stats(&ecs).colliders, 1);
    assert!(ecs.get::<MotorState>(actor).is_none());
    assert!(ecs.get::<PhysicsPose>(actor).is_none());
    assert!(ecs.get::<Velocity>(actor).is_none());
    assert!(!apply_impulse(&mut ecs, actor, Vec3::Y));
    let p = position(&ecs, actor);
    fixed(&mut ecs, 2);
    assert_eq!(p, position(&ecs, actor));
}

#[test]
fn queries_observe_edits_without_a_step_and_isolate_instances() {
    let (mut a, mut b) = (EcsWorld::new(), EcsWorld::new());
    let actor = a.spawn((pose(3., 0., 0.), Collider::default())).id();
    let other = b.spawn((pose(8., 0., 0.), Collider::default())).id();
    assert_eq!(actor, other);
    sync(&mut a);
    sync(&mut b);
    let hit =
        |ecs: &EcsWorld| raycast(ecs, Vec3::ZERO, Vec3::X * 7., 10., Default::default()).unwrap();
    assert_ne!(hit(&a).world, hit(&b).world);
    assert_eq!(hit(&a).entity, actor);
    assert_eq!(hit(&a).normal, -Vec3::X);
    assert_eq!(hit(&b).distance, 7.5);
    let sweep = cast_shape(
        &a,
        QueryShape::Sphere { radius: 0.25 },
        Vec3::ZERO,
        Quat::IDENTITY,
        Vec3::X * 4.,
        Default::default(),
    )
    .unwrap();
    assert!((sweep.distance - 2.25).abs() < 1.0e-3);
    assert!((sweep.point.x - 2.5).abs() < 1.0e-3);
    assert!(
        overlap_sphere(
            &a,
            Vec3::X * 3.,
            0.1,
            PhysicsQueryFilter {
                exclude: Some(actor),
                ..Default::default()
            }
        )
        .is_empty()
    );
    a.get_mut::<Pose>(actor).unwrap().translation[0] = 5.;
    sync(&mut a);
    assert_eq!(hit(&a).distance, 4.5);
    assert!(overlap_sphere(&a, Vec3::X * 3., 0.1, Default::default()).is_empty());
    assert!(raycast(&a, Vec3::ZERO, Vec3::ZERO, 10., Default::default()).is_none());
    assert_eq!(stats(&a).tick, 0);
    let old = hit(&a).world;
    a.insert_resource(PhysicsInstance(WorldInstanceId::next()));
    assert!(raycast(&a, Vec3::ZERO, Vec3::X, 10., Default::default()).is_none());
    sync(&mut a);
    assert_ne!(hit(&a).world, old);
    a.despawn(actor);
    sync(&mut a);
    assert_eq!(stats(&a).colliders, 0);
    assert_eq!(hit(&b).distance, 7.5);
}

#[test]
fn two_sided_layers_activity_and_slot_reuse_preserve_trigger_edges() {
    let mut ecs = EcsWorld::new();
    let sensor = ecs
        .spawn((
            Pose::default(),
            Collider {
                layer: 2,
                mask: 4,
                sensor: true,
                ..Default::default()
            },
        ))
        .id();
    let actor = ecs
        .spawn((
            Pose::default(),
            unweighted(),
            Collider {
                layer: 4,
                mask: 1,
                ..Default::default()
            },
            LevelActivity(true),
        ))
        .id();
    fixed(&mut ecs, 1);
    assert!(events(&ecs).is_empty());
    let filter = PhysicsQueryFilter {
        layer: 4,
        mask: 2,
        include_sensors: true,
        exclude: None,
    };
    assert_eq!(overlap_sphere(&ecs, Vec3::ZERO, 1., filter), [sensor]);
    assert!(
        overlap_sphere(
            &ecs,
            Vec3::ZERO,
            1.,
            PhysicsQueryFilter { layer: 1, ..filter }
        )
        .is_empty()
    );
    assert_eq!(
        overlap_sphere(&ecs, Vec3::ZERO, 1., Default::default()),
        [actor]
    );
    ecs.get_mut::<Collider>(actor).unwrap().mask = 2;
    fixed(&mut ecs, 2);
    assert_eq!(events(&ecs).len(), 1);
    assert!(events(&ecs)[0].sensor);
    assert_eq!(events(&ecs)[0].phase, PhysicsEventPhase::Enter);
    fixed(&mut ecs, 3);
    assert_eq!(events(&ecs)[0].phase, PhysicsEventPhase::Stay);
    ecs.get_mut::<LevelActivity>(actor).unwrap().0 = false;
    streaming::StreamingActivitySystem(&mut ecs);
    sync(&mut ecs);
    assert_eq!(stats(&ecs).bodies, 1);
    assert!(!apply_force(&mut ecs, actor, Vec3::X));
    fixed(&mut ecs, 4);
    assert_eq!(events(&ecs)[0].phase, PhysicsEventPhase::Exit);
    assert_eq!(stats(&ecs).intersections, 0);
    ecs.get_mut::<LevelActivity>(actor).unwrap().0 = true;
    streaming::StreamingActivitySystem(&mut ecs);
    fixed(&mut ecs, 5);
    assert_eq!(events(&ecs)[0].phase, PhysicsEventPhase::Enter);
    let slot = ecs.despawn_no_free(actor).unwrap();
    let recycled = ecs
        .spawn_at(
            slot,
            (
                Pose::default(),
                Collider {
                    layer: 4,
                    mask: 2,
                    ..Default::default()
                },
            ),
        )
        .unwrap()
        .id();
    assert_ne!(recycled, actor);
    fixed(&mut ecs, 6);
    assert_eq!(events(&ecs).len(), 2);
    let [exit, enter] = events(&ecs) else {
        unreachable!()
    };
    assert_eq!(exit.phase, PhysicsEventPhase::Exit);
    assert!([exit.a, exit.b].contains(&actor));
    assert_eq!(enter.phase, PhysicsEventPhase::Enter);
    assert!([enter.a, enter.b].contains(&recycled));
    assert_eq!(enter.tick, 6);
}

#[test]
fn removing_a_collider_between_ticks_closes_the_pair_even_if_the_body_stays() {
    let mut ecs = EcsWorld::new();
    ecs.spawn((
        Pose::default(),
        Collider {
            sensor: true,
            ..Default::default()
        },
    ));
    let actor = ecs
        .spawn((Pose::default(), unweighted(), Collider::default()))
        .id();
    fixed(&mut ecs, 1);
    assert_eq!(stats(&ecs).intersections, 1);
    ecs.entity_mut(actor).remove::<Collider>();
    sync(&mut ecs);
    assert_eq!(stats(&ecs).intersections, 0);
    assert_eq!(stats(&ecs).bodies, 2);
    assert_eq!(stats(&ecs).colliders, 1);
    ecs.entity_mut(actor).insert(Collider::default());
    fixed(&mut ecs, 2);
    let phases: Vec<_> = events(&ecs).iter().map(|e| e.phase).collect();
    assert_eq!(phases, [PhysicsEventPhase::Exit, PhysicsEventPhase::Enter]);
}

#[test]
fn commands_accumulate_once_and_update_world_space_velocity_and_local_poses() {
    let mut ecs = EcsWorld::new();
    let parent = ecs
        .spawn(Pose {
            rotation: [0., 0., std::f32::consts::FRAC_PI_2],
            scale: [2.; 3],
            ..pose(4., 1., 0.)
        })
        .id();
    let entity = ecs
        .spawn((
            ChildOf(parent),
            Pose::default(),
            RigidBody {
                mass: 2.,
                ..unweighted()
            },
            Collider::default(),
        ))
        .id();
    assert!(apply_impulse(&mut ecs, entity, Vec3::Y));
    assert!(apply_impulse(&mut ecs, entity, Vec3::Y));
    assert!(apply_force(&mut ecs, entity, Vec3::Y * 120.));
    assert!(!apply_force(&mut ecs, entity, Vec3::NAN));
    assert!(!apply_force(&mut ecs, parent, Vec3::Z));
    sync(&mut ecs);
    sync(&mut ecs);
    assert_eq!(position(&ecs, entity), Vec3::ZERO);
    fixed(&mut ecs, 1);
    let velocity = Vec3::from(ecs.get::<Velocity>(entity).unwrap().linear);
    assert!(velocity.abs_diff_eq(Vec3::Y * 2., 1.0e-4), "{velocity:?}");
    // The impulse starts at 1 m/s. Each Rapier substep adds 1/n m/s
    // before integrating, then the parent scale halves the local distance.
    let n = read(&ecs)
        .unwrap()
        .sim
        .integration_parameters
        .num_solver_iterations as f32;
    let expected = (1. + (n + 1.) / (2. * n)) * DT / 2.;
    assert!(position(&ecs, entity).abs_diff_eq(Vec3::X * expected, 1.0e-4));
    let poses = *ecs.get::<PhysicsPose>(entity).unwrap();
    assert_eq!(poses.previous, Pose::default());
    assert_eq!(poses.current, *ecs.get::<Pose>(entity).unwrap());
    assert_eq!(poses.current.scale, [1.; 3]);
    fixed(&mut ecs, 2);
    assert_eq!(
        ecs.get::<Velocity>(entity).unwrap().linear,
        velocity.to_array()
    );
    assert_eq!(
        ecs.get::<PhysicsPose>(entity).unwrap().previous,
        poses.current
    );
    ecs.get_mut::<Pose>(entity).unwrap().translation = [3., 0., 0.];
    sync(&mut ecs);
    assert_eq!(
        overlap_sphere(&ecs, Vec3::new(4., 7., 0.), 0.1, Default::default()),
        [entity]
    );
}

#[test]
fn falling_body_contacts_sleep_and_wake_without_rebuilding_handles() {
    let mut ecs = EcsWorld::new();
    let ground = floor(&mut ecs);
    let actor = ecs
        .spawn((pose(0., 2., 0.), RigidBody::default(), Collider::default()))
        .id();
    sync(&mut ecs);
    let handle = read(&ecs).unwrap().objects[&actor].body;
    let mut enter = 0;
    for i in 1..=240 {
        fixed(&mut ecs, i);
        for event in events(&ecs) {
            assert!(!event.sensor);
            if event.phase == PhysicsEventPhase::Enter {
                enter += 1;
                assert_eq!(event.world, ecs.resource::<PhysicsInstance>().0);
                assert!([event.a, event.b].contains(&ground));
                let up = if event.a == ground {
                    event.normal
                } else {
                    -event.normal
                };
                assert!(up.y > 0.99);
                assert!(event.point.is_finite());
            }
        }
    }
    assert!(enter >= 1);
    assert_eq!(stats(&ecs).contacts, 1);
    assert_eq!(read(&ecs).unwrap().objects[&actor].body, handle);
    assert!((position(&ecs, actor).y - 0.5).abs() < 0.01);
    assert_eq!(stats(&ecs).sleeping, 1);
    apply_impulse(&mut ecs, actor, Vec3::Y * 4.);
    fixed(&mut ecs, 241);
    assert!(position(&ecs, actor).y > 0.54);
    assert_eq!(stats(&ecs).sleeping, 0);
    fixed(&mut ecs, 242);
    assert_eq!(stats(&ecs).contacts, 0);
}

#[test]
fn joint_rebinds_after_edit_and_dies_with_endpoint() {
    let mut ecs = EcsWorld::new();
    let a = ecs
        .spawn((
            Pose::default(),
            RigidBody {
                kind: BodyKind::Static,
                ..Default::default()
            },
        ))
        .id();
    let b = ecs
        .spawn((pose(0., -2., 0.), RigidBody::default(), Collider::default()))
        .id();
    let mut spec = PhysicsJoint::new(a, b, JointKind::Fixed);
    spec.anchor_a = Vec3::NEG_Y * 2.;
    let joint = ecs.spawn(spec).id();
    for i in 1..=60 {
        fixed(&mut ecs, i);
    }
    assert!(position(&ecs, b).abs_diff_eq(Vec3::NEG_Y * 2., 0.01));
    for kind in [
        JointKind::Spherical,
        JointKind::Revolute {
            axis: Vec3::X,
            limits: Some([-0.5, 0.5]),
        },
        JointKind::Prismatic {
            axis: Vec3::Y,
            limits: Some([-1., 1.]),
        },
        JointKind::Rope { max_length: 2. },
        JointKind::Spring {
            rest_length: 1.,
            stiffness: 20.,
            damping: 1.,
        },
    ] {
        ecs.get_mut::<PhysicsJoint>(joint).unwrap().kind = kind;
        sync(&mut ecs);
        assert_eq!(stats(&ecs).joints, 1);
        assert_eq!(read(&ecs).unwrap().sim.impulse_joints.len(), 1);
    }
    ecs.get_mut::<PhysicsJoint>(joint).unwrap().kind = JointKind::Revolute {
        axis: Vec3::ZERO,
        limits: None,
    };
    sync(&mut ecs);
    assert_eq!(stats(&ecs).joints, 0);
    ecs.entity_mut(joint).insert(spec);
    sync(&mut ecs);
    ecs.despawn(a);
    fixed(&mut ecs, 61);
    assert_eq!(stats(&ecs).joints, 0);
    assert!(position(&ecs, b).y < -2.);
}

#[test]
fn unanimated_motor_moves_jumps_and_stops_at_wall() {
    let mut ecs = EcsWorld::new();
    floor(&mut ecs);
    ecs.spawn((
        pose(2., 1., 0.),
        Collider {
            size: [0.2, 2., 8.],
            ..Default::default()
        },
    ));
    ecs.spawn((
        pose(0.5, 1., 0.),
        Collider {
            sensor: true,
            ..Default::default()
        },
    ));
    let actor = ecs
        .spawn((
            pose(0., 0.9, 0.),
            CharacterMotor::default(),
            MotorInput {
                velocity: [4., 0., 0.],
                jump: false,
            },
        ))
        .id();
    for i in 1..=40 {
        fixed(&mut ecs, i);
    }
    let p = position(&ecs, actor);
    assert!((1.5..1.56).contains(&p.x), "{p:?}");
    assert!(ecs.get::<MotorState>(actor).unwrap().grounded);
    ecs.entity_mut(actor).insert(MotorInput {
        jump: true,
        ..Default::default()
    });
    begin_step(&mut ecs, 41, DT);
    let jump = position(&ecs, actor);
    assert!(jump.y > p.y + 0.06);
    assert!(!ecs.get::<MotorInput>(actor).unwrap().jump);
    end_step(&mut ecs, 41, DT);
    assert_eq!(position(&ecs, actor), jump);
    assert!(!ecs.get::<MotorState>(actor).unwrap().grounded);
    for i in 42..=140 {
        fixed(&mut ecs, i);
    }
    assert!(ecs.get::<MotorState>(actor).unwrap().grounded);
    assert!((position(&ecs, actor).y - 0.9).abs() < 0.02);
}

#[test]
fn platform_carries_passenger_once_through_repeated_sync() {
    let mut ecs = EcsWorld::new();
    let platform = floor(&mut ecs);
    ecs.entity_mut(platform).insert(RigidBody {
        kind: BodyKind::Kinematic,
        ..Default::default()
    });
    let actor = ecs
        .spawn((pose(1., 0.9, 0.), CharacterMotor::default()))
        .id();
    fixed(&mut ecs, 1);
    assert!(ecs.get::<MotorState>(actor).unwrap().grounded);
    ecs.get_mut::<Pose>(platform).unwrap().translation = [0.5, -0.25, 0.];
    sync(&mut ecs);
    fixed(&mut ecs, 2);
    let moved = position(&ecs, actor);
    assert!(
        moved.abs_diff_eq(Vec3::new(1.5, 1.15, 0.), 0.02),
        "{moved:?}"
    );
    fixed(&mut ecs, 3);
    assert!(position(&ecs, actor).abs_diff_eq(moved, 0.01));
    ecs.get_mut::<Pose>(platform).unwrap().rotation[1] = std::f32::consts::FRAC_PI_2;
    fixed(&mut ecs, 4);
    assert!(position(&ecs, actor).abs_diff_eq(Vec3::new(0.5, 1.15, -1.), 0.02));
    ecs.despawn(platform);
    sync(&mut ecs);
    assert!(!ecs.get::<MotorState>(actor).unwrap().grounded);
    fixed(&mut ecs, 5);
    assert!(ecs.get::<MotorState>(actor).unwrap().vertical_speed < 0.);
}

#[test]
fn root_motion_uses_parent_space_and_preserves_custom_controller() {
    let mut ecs = EcsWorld::new();
    let fallback: Arc<dyn CharacterController> = Arc::new(MovementBounds {
        max: Vec3::splat(0.1),
        ..Default::default()
    });
    ecs.insert_resource(CharacterPhysics(fallback.clone()));
    floor(&mut ecs);
    let parent = ecs.spawn(pose(3., 2., 0.)).id();
    let actor = ecs
        .spawn((
            ChildOf(parent),
            pose(0., -1.1, 0.),
            CharacterMotor::default(),
        ))
        .id();
    let other = ecs.spawn(Pose::default()).id();
    ecs.spawn((
        pose(5., 1., 0.),
        Collider {
            size: [0.2, 2., 8.],
            ..Default::default()
        },
    ));
    begin_step(&mut ecs, 1, DT);
    let controller = ecs.resource::<CharacterPhysics>().0.clone();
    let start = *ecs.get::<Pose>(actor).unwrap();
    let intent = Motion {
        translation: [5., 0., 0.],
        yaw: 0.3,
    };
    let mut next = start;
    controller.move_root(actor, &mut next, intent, DT);
    assert!((1.5..1.56).contains(&next.translation[0]));
    assert!((next.rotation[1] - 0.3).abs() < 0.001);
    let probe = controller.root_at(actor, start, next, intent, 1.);
    assert!(probe.abs_diff_eq(Mat4::from(next.affine()), 1.0e-4));
    assert_eq!(*ecs.get::<Pose>(actor).unwrap(), start);
    let ground = controller.ground(actor, Vec3::new(0., -1.9, 0.)).unwrap();
    assert!((ground.position.y + 2.).abs() < 0.001);
    assert_eq!(ground.normal, Vec3::Y);
    let mut free = Pose::default();
    controller.move_root(other, &mut free, intent, DT);
    assert_eq!(free.translation[0], 0.1);
    ecs.entity_mut(actor).insert(next);
    end_step(&mut ecs, 1, DT);
    assert!(
        (ecs.get::<MotorState>(actor).unwrap().displacement[0] - next.translation[0]).abs() < 0.001
    );
    ecs.entity_mut(actor).remove::<CharacterMotor>();
    sync(&mut ecs);
    assert!(Arc::ptr_eq(
        &fallback,
        &ecs.resource::<CharacterPhysics>().0
    ));
}
