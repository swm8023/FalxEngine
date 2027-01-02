//! Gameplay probe for the packaged impact scene. No host-only physics access.
use falx_runtime::{
    foundation::{Error, Result, math::Vec3},
    gameplay::{GameplayContext, GameplayHost},
    physics::{FixedClock, PhysicsQueryFilter, RigidBody, Velocity},
    scene::Pose,
};

#[derive(Default)]
pub struct Behavior {
    start: Vec3,
    start_tick: u64,
}

impl GameplayHost for Behavior {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        falx_runtime::foundation::log::init(Default::default());
        let actor = ctx
            .owner
            .ok_or_else(|| Error("expected the roller".into()))?;
        let pose = ctx
            .world
            .ecs
            .get::<Pose>(actor)
            .ok_or_else(|| Error("missing pose".into()))?;
        let p = Vec3::from(pose.translation);
        let hit = ctx.physics().raycast(
            p + 2. * Vec3::Y,
            -Vec3::Y,
            3.,
            PhysicsQueryFilter::default(),
        );
        if hit.is_none_or(|h| {
            h.entity != actor || ctx.world.resolve_entity(h.handle()) != Some(actor)
        }) {
            return Err(Error("first-frame scene query missed the roller".into()));
        }
        // Packaged behaviors can stream in after the map. The project holds
        // the ball stationary until this first successful gameplay query.
        self.start = p;
        self.start_tick = ctx.physics().stats().tick;
        ctx.world
            .ecs
            .get_mut::<RigidBody>(actor)
            .unwrap()
            .gravity_scale = 1.;
        Ok(())
    }

    fn on_fixed_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        if dt != FixedClock::STEP {
            return Err(Error("unexpected physics step".into()));
        }
        if ctx.fixed_tick == Some(self.start_tick + 1) {
            let actor = ctx.owner.unwrap();
            if !ctx.physics().apply_impulse(actor, Vec3::X * 2.5) {
                return Err(Error("roller rejected the impulse".into()));
            }
        }
        Ok(())
    }

    fn on_after_physics(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
        if ctx.fixed_tick != Some(self.start_tick + 4) {
            return Ok(());
        }
        let actor = ctx.owner.unwrap();
        let delta = Vec3::from(ctx.world.ecs.get::<Pose>(actor).unwrap().translation) - self.start;
        let velocity = ctx.world.ecs.get::<Velocity>(actor).unwrap().linear;
        let stats = ctx.physics().stats();
        if stats.tick != self.start_tick + 4
            || stats.skipped != 0
            || stats.dynamic != 7
            || stats.sensors != 1
            || !(0.030..0.037).contains(&delta.x)
            || delta.y >= -0.01
            || (velocity[0] - 0.5).abs() > 0.001
        {
            return Err(Error(format!(
                "impact validation failed: {stats:?} {delta:?} {velocity:?}"
            )));
        }
        ctx.log(format!(
            "physics tick=4 dynamic=7 sensors=1 dx={:.5} dy={:.5} world_tick={}",
            delta.x, delta.y, stats.tick
        ));
        Ok(())
    }
}
