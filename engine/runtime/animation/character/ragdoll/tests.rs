use super::*;
use crate::{
    animation::{
        AnimationBudget, CharacterAnimator, FixedClock,
        tests::{GRAPH, assets},
    },
    application::Application,
    ecs::ChildOf,
    fileloader::cooked::SceneAsset,
    foundation::WorldId,
    gameplay::{GameplayContext, GameplayHost, PlayConfig},
    physics::{self, Collider, ColliderShape, JointKind, PhysicsJoint, Velocity},
    scene::streaming::LevelActivity,
};

fn scene() -> (Application, Entity) {
    let mut app = Application::default();
    app.assets = assets();
    app.start_play_session(
        PlayConfig::default(),
        None,
        &SceneAsset::default(),
        640,
        480,
    )
    .unwrap();
    let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
    let actor = ecs
        .spawn((CharacterAnimator::new(GRAPH), Pose::default()))
        .id();
    app.simulate(0.).unwrap();
    (app, actor)
}

fn position(ecs: &EcsWorld, actor: Entity, index: usize) -> Vec3 {
    let animator = ecs.get::<RuntimeAnimator>(actor).unwrap();
    let world = hierarchy::live_model(ecs, Some(actor)).unwrap();
    (world * animator.player.globals()[index]).w_axis.truncate()
}

fn pose(translation: [f32; 3]) -> Pose {
    Pose {
        translation,
        ..Default::default()
    }
}

#[test]
fn partial_blend_tracks_live_parent_spaces_and_releases_a_held_pose() {
    let (mut app, actor) = scene();
    let id = WorldId(1);
    let world = app.worlds.get_mut(&id).unwrap();
    let parent = world
        .ecs
        .spawn(Pose {
            rotation: [0., std::f32::consts::FRAC_PI_2, 0.],
            scale: [2., 2., 2.],
            ..pose([4., 1., 0.])
        })
        .id();
    world.ecs.entity_mut(actor).insert(ChildOf(parent));
    let anchor = world.ecs.spawn(pose([-1., 3., 2.])).id();
    let body = world
        .ecs
        .spawn((
            ChildOf(anchor),
            pose([2., 1., 1.]),
            RigidBody::default(),
            LevelActivity(true),
        ))
        .id();
    world
        .ecs
        .get_mut::<RuntimeAnimator>(actor)
        .unwrap()
        .drive(|player| player.sample_clip("move", 0.5))
        .unwrap();
    let original = position(&world.ecs, actor, 1);
    let sibling = position(&world.ecs, actor, 2);
    let mut arm = RagdollBone::new("arm", world.entity_handle(body).unwrap());
    arm.weight = 0.5;
    let mut ragdoll = Ragdoll::bind(world, actor, [arm]).unwrap();
    ragdoll.set_weight(0.5).unwrap();
    world.ecs.entity_mut(actor).insert(ragdoll);
    let target = Vec3::new(1., 4., 3.);
    for _ in 0..3 {
        app.simulate(0.).unwrap();
        let ecs = &app.worlds[&id].ecs;
        assert!(position(ecs, actor, 1).abs_diff_eq(original.lerp(target, 0.25), 1e-5));
        assert!(position(ecs, actor, 2).abs_diff_eq(sibling, 1e-5));
    }
    let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
    ecs.get_mut::<LevelActivity>(body).unwrap().0 = false;
    ecs.get_mut::<Ragdoll>(actor)
        .unwrap()
        .fade_to(0., FixedClock::STEP * 2.)
        .unwrap();
    app.simulate(FixedClock::STEP).unwrap();
    assert!(position(&app.worlds[&id].ecs, actor, 1).abs_diff_eq(original, 1e-5));
    let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
    assert_eq!(ecs.get::<Ragdoll>(actor).unwrap().weight(), 0.5);
    ecs.get_mut::<LevelActivity>(body).unwrap().0 = true;
    app.simulate(FixedClock::STEP).unwrap();
    let ecs = &app.worlds[&id].ecs;
    assert_eq!(ecs.get::<Ragdoll>(actor).unwrap().weight(), 0.25);
    let target = hierarchy::live_model(ecs, Some(body))
        .unwrap()
        .w_axis
        .truncate();
    let partial = original.lerp(target, 0.125);
    assert!(position(ecs, actor, 1).abs_diff_eq(partial, 1e-5));
    app.set_play_paused(true);
    app.simulate(1.).unwrap();
    let ecs = &app.worlds[&id].ecs;
    assert_eq!(ecs.get::<Ragdoll>(actor).unwrap().weight(), 0.25);
    assert!(position(ecs, actor, 1).abs_diff_eq(partial, 1e-5));
    app.set_play_paused(false);
    app.simulate(FixedClock::STEP).unwrap();
    assert!(position(&app.worlds[&id].ecs, actor, 1).abs_diff_eq(original, 1e-5));
    assert!(app.worlds[&id].ecs.get::<RigidBody>(body).is_some());
}

#[test]
fn whole_ragdoll_follows_jointed_bodies_parent_first_even_without_visual_quota() {
    let (mut app, actor) = scene();
    let id = WorldId(1);
    let world = app.worlds.get_mut(&id).unwrap();
    world
        .ecs
        .resource_mut::<AnimationBudget>()
        .configure(Some(0), 6);
    let sphere = Collider {
        shape: ColliderShape::Sphere,
        radius: 0.12,
        ..Default::default()
    };
    let hip = world
        .ecs
        .spawn((
            Pose {
                rotation: [0.4, 0., 0.],
                ..pose([0., 4., 0.])
            },
            RigidBody::default(),
            sphere,
            Velocity {
                angular: [0., 0., 1.],
                ..Default::default()
            },
        ))
        .id();
    let mut limb = |x| {
        let e = world
            .ecs
            .spawn((pose([x, 4., 0.]), RigidBody::default(), sphere))
            .id();
        let mut joint = PhysicsJoint::new(hip, e, JointKind::Spherical);
        joint.anchor_a = Vec3::X * x;
        world.ecs.entity_mut(e).insert(joint);
        e
    };
    let arm = limb(1.);
    let leg = limb(-1.);
    let bones = [("arm", arm), ("leg", leg), ("hip", hip)]
        .map(|(name, body)| RagdollBone::new(name, world.entity_handle(body).unwrap()));
    let rig = Ragdoll::bind(world, actor, bones).unwrap();
    world.ecs.entity_mut(actor).insert(rig);
    for _ in 0..4 {
        app.simulate(0.05).unwrap();
        let ecs = &app.worlds[&id].ecs;
        assert_eq!(physics::stats(ecs).joints, 2);
        let animator = ecs.get::<RuntimeAnimator>(actor).unwrap();
        let palette = animator.player.palette(0).unwrap();
        for (i, body) in [hip, arm, leg].into_iter().enumerate() {
            let target = hierarchy::live_model(ecs, Some(body)).unwrap();
            assert!(animator.player.globals()[i].abs_diff_eq(target, 1e-4));
            assert!(animator.render_globals()[i].abs_diff_eq(target, 1e-4));
            assert!(palette[i].abs_diff_eq(target, 1e-4));
        }
    }
    let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
    assert!(position(ecs, actor, 0).y < 4.);
    ecs.get_mut::<Ragdoll>(actor)
        .unwrap()
        .fade_to(0., FixedClock::STEP)
        .unwrap();
    app.simulate(FixedClock::STEP).unwrap();
    let ecs = &app.worlds[&id].ecs;
    assert!(position(ecs, actor, 0).abs_diff_eq(Vec3::ZERO, 1e-5));
    assert!(position(ecs, actor, 1).abs_diff_eq(Vec3::X * (13. * FixedClock::STEP), 1e-4));
    assert_eq!(physics::stats(ecs).joints, 2);
}

#[test]
fn interpolation_uses_adjacent_physics_ticks_and_detaching_restores_the_current_pose() {
    let (mut app, actor) = scene();
    let id = WorldId(1);
    let world = app.worlds.get_mut(&id).unwrap();
    let body = world
        .ecs
        .spawn((
            pose([0., 3., 0.]),
            RigidBody::default(),
            Velocity {
                linear: [3., 0., 0.],
                ..Default::default()
            },
        ))
        .id();
    let bone = RagdollBone::new("hip/arm", world.entity_handle(body).unwrap());
    let rig = Ragdoll::bind(world, actor, [bone]).unwrap();
    world.ecs.entity_mut(actor).insert(rig);
    app.simulate(FixedClock::STEP).unwrap();
    let previous = position(&app.worlds[&id].ecs, actor, 1);
    app.simulate(FixedClock::STEP * 1.5).unwrap();
    let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
    let current = Vec3::from(ecs.get::<Pose>(body).unwrap().translation);
    let rendered = |ecs: &EcsWorld| {
        ecs.get::<RuntimeAnimator>(actor).unwrap().render_globals()[1]
            .w_axis
            .truncate()
    };
    assert!(!current.abs_diff_eq(previous, 1e-4));
    assert!(position(ecs, actor, 1).abs_diff_eq(current, 1e-5));
    assert!(rendered(ecs).abs_diff_eq(previous.lerp(current, 0.5), 1e-5));
    ecs.entity_mut(actor).remove::<Ragdoll>();
    app.simulate(0.).unwrap();
    let ecs = &app.worlds[&id].ecs;
    let animated = Vec3::X * (2. * FixedClock::STEP);
    assert!(rendered(ecs).abs_diff_eq(animated, 1e-5));
    assert!(position(ecs, actor, 1).abs_diff_eq(animated, 1e-5));
    assert!(ecs.get::<RigidBody>(body).is_some());
}

#[test]
fn post_physics_can_attach_and_the_commit_gate_releases_before_extraction() {
    struct Toggle(Entity, Entity);
    impl GameplayHost for Toggle {
        fn on_after_physics(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
            let world = &mut *ctx.world;
            match ctx.fixed_tick.unwrap() {
                1 => {
                    let hand = RagdollBone::new("arm", world.entity_handle(self.1).unwrap());
                    let rig = Ragdoll::bind(world, self.0, [hand])?;
                    world.ecs.entity_mut(self.0).insert(rig);
                }
                2 => {
                    // The activity system publishes this change after commit_cells.
                    world.ecs.get_mut::<LevelActivity>(self.1).unwrap().0 = false;
                    assert!(streaming::active(&world.ecs, self.1));
                }
                _ => {}
            }
            Ok(())
        }
    }

    let (mut app, actor) = scene();
    let id = WorldId(1);
    let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
    let body = ecs
        .spawn((
            pose([2., 4., 1.]),
            RigidBody::default(),
            LevelActivity(true),
        ))
        .id();
    ecs.resource_mut::<AnimationBudget>().configure(Some(0), 6);
    app.play_session_mut()
        .unwrap()
        .set_rust_host(Box::new(Toggle(actor, body)));
    app.simulate(FixedClock::STEP).unwrap();
    let ecs = &app.worlds[&id].ecs;
    let target = Vec3::from(ecs.get::<Pose>(body).unwrap().translation);
    assert!(position(ecs, actor, 1).abs_diff_eq(target, 1e-5));
    app.simulate(FixedClock::STEP).unwrap();
    let ecs = &app.worlds[&id].ecs;
    assert!(!streaming::active(ecs, body));
    assert!(position(ecs, actor, 1).abs_diff_eq(Vec3::X * (2. * FixedClock::STEP), 1e-5));
    app.simulate(FixedClock::STEP).unwrap();
    assert_eq!(app.worlds[&id].ecs.resource::<AnimationBudget>().solved, 0);
}

#[test]
fn stale_handles_foreign_worlds_and_missing_bodies_cannot_own_a_bone() {
    let (mut app, actor) = scene();
    let id = WorldId(1);
    let world = app.worlds.get_mut(&id).unwrap();
    let body = world
        .ecs
        .spawn((pose([2., 0., 0.]), RigidBody::default()))
        .id();
    let arm = RagdollBone::new("arm", world.entity_handle(body).unwrap());
    let original = position(&world.ecs, actor, 1);
    let mut other = World::new(id);
    let foreign = other
        .ecs
        .spawn((pose([10., 0., 0.]), RigidBody::default()))
        .id();
    let wrong = RagdollBone::new("arm", other.entity_handle(foreign).unwrap());
    assert!(Ragdoll::bind(world, actor, [wrong]).is_err());
    assert!(Ragdoll::bind(world, actor, [arm.clone(), arm.clone()]).is_err());
    let mut rig = Ragdoll::bind(world, actor, [arm.clone()]).unwrap();
    assert!(rig.fade_to(f32::NAN, 1.).is_err());
    assert!(rig.set_bone_weight("arm", -1.).is_err());
    world.ecs.entity_mut(actor).insert(rig);
    app.simulate(0.).unwrap();
    assert_eq!(position(&app.worlds[&id].ecs, actor, 1), Vec3::X * 2.);
    let world = app.worlds.get_mut(&id).unwrap();
    world.ecs.entity_mut(body).remove::<RigidBody>();
    app.simulate(0.).unwrap();
    assert_eq!(position(&app.worlds[&id].ecs, actor, 1), original);
    app.worlds
        .get_mut(&id)
        .unwrap()
        .ecs
        .entity_mut(body)
        .insert(RigidBody::default());
    app.simulate(0.).unwrap();
    assert_eq!(position(&app.worlds[&id].ecs, actor, 1), Vec3::X * 2.);
    let world = app.worlds.get_mut(&id).unwrap();
    world.ecs.despawn(body);
    world.ecs.spawn((pose([50., 0., 0.]), RigidBody::default()));
    assert!(Ragdoll::bind(world, actor, [arm]).is_err());
    // A Cell unmount may despawn the entity between the fixed step and skinning.
    update_ragdolls(&mut world.ecs, true);
    assert_eq!(position(&world.ecs, actor, 1), original);
    app.simulate(0.).unwrap();
    let ecs = &app.worlds[&id].ecs;
    assert_eq!(position(ecs, actor, 1), original);
    assert_eq!(
        ecs.get::<RuntimeAnimator>(actor).unwrap().render_globals()[1]
            .w_axis
            .truncate(),
        original
    );
}

#[test]
fn captured_body_pivot_rotates_the_socket_and_preserves_gameplay_overrides() {
    let (mut app, actor) = scene();
    let id = WorldId(1);
    let world = app.worlds.get_mut(&id).unwrap();
    world
        .ecs
        .get_mut::<RuntimeAnimator>(actor)
        .unwrap()
        .drive(|p| {
            p.set_bone_override(BoneOverride {
                bone: 1,
                space: BoneSpace::Local,
                mode: BoneModifyMode::Replace,
                translation: Some(Vec3::X),
                rotation: None,
                scale: None,
                weight: 1.,
            })?;
            p.solve()
        })
        .unwrap();
    let body = world
        .ecs
        .spawn((pose([2., 0., 0.]), RigidBody::default()))
        .id();
    let link =
        RagdollBone::capture(world, actor, "arm", world.entity_handle(body).unwrap()).unwrap();
    let rig = Ragdoll::bind(world, actor, [link]).unwrap();
    world.ecs.entity_mut(actor).insert(rig);
    world.ecs.get_mut::<Pose>(body).unwrap().rotation[2] = std::f32::consts::FRAC_PI_2;
    app.simulate(0.).unwrap();
    let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
    assert!(position(ecs, actor, 1).abs_diff_eq(Vec3::new(2., -1., 0.), 1e-5));
    let live = ecs.get::<RuntimeAnimator>(actor).unwrap();
    let socket = live.player.socket("muzzle").unwrap().w_axis.truncate();
    assert!(socket.abs_diff_eq(Vec3::X * 2., 1e-5));
    assert_eq!(live.player.bone_overrides().len(), 1);
    ecs.get_mut::<Ragdoll>(actor)
        .unwrap()
        .set_bone_weight("arm", 0.)
        .unwrap();
    app.simulate(0.).unwrap();
    let ecs = &app.worlds[&id].ecs;
    assert_eq!(position(ecs, actor, 1), Vec3::X);
    assert_eq!(
        ecs.get::<RuntimeAnimator>(actor)
            .unwrap()
            .player
            .bone_overrides()
            .len(),
        1
    );
}
