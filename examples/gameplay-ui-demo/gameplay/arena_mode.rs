// @property ui component(UiDocument)
use falx_runtime::{
    foundation::Result,
    gameplay::{GameplayContext, GameplayHost, GameplayValue as V},
    input::KeyCode::*,
    scene::{Light, LocalTransform},
    ui::UiEvent,
};
#[derive(Default)]
pub struct Behavior {
    orbit: f32,
}

fn refresh(ctx: &mut GameplayContext<'_>) -> String {
    let name = ctx
        .instance
        .get("player_name")
        .and_then(V::as_str)
        .unwrap_or("Explorer");
    let diff = ctx
        .instance
        .get("difficulty")
        .and_then(V::as_str)
        .unwrap_or("normal");
    let score = ctx.instance.get("score").and_then(V::as_int).unwrap_or(0);
    let player = format!("{name}:{diff}");
    ctx.set_text(
        "hud_player_label",
        format!("Player: {name} | Diff: {diff} | Score: {score}"),
    );
    let pct = (score % 10) as f32 / 10.;
    ctx.set_progress("hud_energy_bar", if pct <= 0. { 0.2 } else { pct });
    player
}

impl GameplayHost for Behavior {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        let player = refresh(ctx);
        ctx.log(format!("ARENA_STARTED:{player}"));
        Ok(())
    }
    fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, event: &UiEvent) -> Result<()> {
        if let UiEvent::Click { id, .. } = event {
            match id.as_str() {
                "btn_pulse" => {
                    let score = ctx.instance.get("score").and_then(V::as_int).unwrap_or(0) + 1;
                    ctx.instance.set("score", V::Int(score));
                    refresh(ctx);
                    if let Some(sun) = ctx.find_entity("Sun Light")
                        && let Some(mut light) = ctx.world.ecs.get_mut::<Light>(sun)
                    {
                        light.0.intensity = 3.5 + (score % 4) as f32 * 0.8;
                    }
                    ctx.log(format!("ARENA_PULSE:{score}"));
                }
                "btn_back_title" => {
                    ctx.log("ARENA_BACK_TITLE");
                    ctx.load_scene("title");
                }
                _ => (),
            }
        }
        Ok(())
    }
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        self.orbit += dt * 1.6;
        if let Some(e) = ctx.find_entity("OrbitOrb")
            && let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e)
        {
            t.0.translation = [self.orbit.cos() * 2.5, 1.4, self.orbit.sin() * 2.5];
        }
        if let Some(e) = ctx.find_entity("ArenaBeacon")
            && !ctx.input().keyboard_captured_by_ui
        {
            let axis = |p, n| {
                (ctx.input().is_key_down(p) as i8 - ctx.input().is_key_down(n) as i8) as f32
                    * dt
                    * 3.
            };
            let (x, z) = (axis(D, A), axis(S, W));
            if let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e) {
                t.0.translation[0] += x;
                t.0.translation[2] += z;
                t.0.rotation = [0., self.orbit * 0.6, 0.];
            }
        }
        Ok(())
    }
    fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        ctx.log("ARENA_STOPPED");
        Ok(())
    }
}
