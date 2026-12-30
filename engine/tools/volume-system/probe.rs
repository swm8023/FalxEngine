// Copied to the disposable project's gameplay directory. The values in the
// logs are from the last published world, including actual camera limits.
// @volume Street {"key":{"native":"game.street"},"version":1,"fields":[{"key":"scale","default":{"float":0.0}}]}
use falx_runtime::{
    binding::{LightProfile, Resolved},
    environment::render_params::ViewLimits,
    foundation::{Result, math::Vec3},
    gameplay::{GameplayContext, GameplayHost},
    scene::{Light, WorldTransform},
    volume::{VolumeHandle, VolumeTarget},
};

#[derive(Default, falx_runtime::fileloader::ecs_asset::FalxComponent)]
#[falx(profile, key = "game.street", version = 1)]
pub struct Street {
    #[falx(source)]
    pub scale: f32,
}

#[derive(Default)]
pub struct Behavior {
    step: u8,
    lens: Option<VolumeHandle>,
    dimmer: Option<VolumeHandle>,
}

impl GameplayHost for Behavior {
    fn on_start(&mut self, _: &mut GameplayContext<'_>) -> Result<()> {
        // The cloud DLL/so links its own log facade. On a statically linked
        // player the launcher has already installed the process logger.
        #[cfg(not(target_arch = "wasm32"))]
        falx_runtime::foundation::log::init(Default::default());
        Ok(())
    }

    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
        if self.step == 4 || !ctx.world.volumes().required_ready() {
            return Ok(());
        }
        let Some(view) = ctx.world.views.first() else {
            return Ok(());
        };
        let (id, camera) = (view.id, view.main_camera);
        let Some(post) = ctx
            .world
            .volume_post_process(id, camera, ViewLimits::default())?
        else {
            return Ok(());
        };
        let [Some(sun), Some(a), Some(b)] =
            [2, 3, 4].map(|i| ctx.world.resolve_instance_path(&[i]))
        else {
            return Ok(());
        };
        let [Some(first), Some(second)] = [a, b].map(|e| {
            ctx.world
                .ecs
                .get::<Resolved<Light>>(e)
                .map(|l| l.0.0.intensity)
        }) else {
            return Ok(());
        };
        let fog = ctx.volume_slot::<f32>("post_process", "fog_density")?;
        if self.step == 0 {
            // Local assets can arrive after the global baseline.
            if (ctx.volume_query(Vec3::ZERO, 1, fog)? - 0.002).abs() > 1e-6 {
                return Ok(());
            }
            let mut values = Vec::new();
            for x in [8., 6., 4., 2., 0.] {
                values.push(ctx.volume_query(Vec3::X * x, 1, fog)?);
            }
            let mut scales = Vec::new();
            for field in [
                ctx.volume_field("Light", LightProfile::INTENSITY_SCALE)?,
                ctx.volume_field("Street", Street::SCALE)?,
                ctx.volume_slot("Climate", "scale")?,
            ] {
                scales.push(ctx.volume_query(Vec3::ZERO, 1, field)?);
            }
            let direction = ctx
                .world
                .ecs
                .get::<WorldTransform>(sun)
                .unwrap()
                .model
                .transform_vector3(Vec3::Z);
            ctx.log(format!(
                "T13 sample {values:?} {scales:?} {:?} {}",
                direction.to_array(),
                ctx.volume_hour()
            ));
            let target = VolumeTarget::Entity(ctx.world.entity_handle(a).unwrap());
            let dimmer = ctx.volume_acquire(target, "dimmer", 1, 1.)?;
            ctx.volume_light_scale(dimmer, 0.5)?;
            self.dimmer = Some(dimmer);
            let target = VolumeTarget::View(id, ctx.world.entity_handle(camera).unwrap());
            let lens = ctx.volume_acquire(target, "director", 1, 1.)?;
            ctx.volume_set(
                lens,
                ctx.volume_slot::<f32>("post_process", "focus_distance")?,
                2.,
            )?;
            self.lens = Some(lens);
        }
        let s = post.settings;
        ctx.log(format!(
            "T13 frame {} {first} {second} {} {} {} {}",
            self.step,
            s.fog_density,
            s.focus_distance,
            s.fog,
            post.adjustments.len()
        ));
        if self.step == 1 {
            ctx.volume_transition([("rain".into(), 1.)].into(), 0.)?;
        } else if self.step == 2 {
            ctx.volume_release(self.lens.take().unwrap())?;
            ctx.volume_release(self.dimmer.take().unwrap())?;
        }
        self.step += 1;
        Ok(())
    }
}
