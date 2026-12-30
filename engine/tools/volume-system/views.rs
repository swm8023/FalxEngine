// Exercise distinct GameViews during Play without changing the editor world.
use falx_runtime::{
    foundation::{Result, ViewId},
    gameplay::{GameplayContext, GameplayHost},
};

#[derive(Default)]
pub struct Behavior;

impl GameplayHost for Behavior {
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
        if ctx.world.views.len() != 1 {
            return Ok(());
        }
        let Some(eye) = ctx.world.resolve_instance_path(&[17]) else {
            return Ok(());
        };
        let main = &mut ctx.world.views[0];
        if main.main_camera == eye || !main.cameras.contains(&eye) {
            return Ok(());
        }
        main.cameras.retain(|c| *c != eye);
        let mut exterior = main.clone();
        exterior.id = ViewId(17);
        exterior.main_camera = eye;
        exterior.cameras = vec![eye];
        ctx.world.views.push(exterior);
        Ok(())
    }
}
