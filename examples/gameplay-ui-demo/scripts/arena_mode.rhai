// @property ui component(UiDocument)
// Arena Scene GameMode script (reads persisted GameInstance state across map switch)
let orbit_t = 0.0;

fn refresh_hud(ctx) {
    let name = ctx.game.get_state("player_name");
    if name == () { name = "Explorer"; }
    let diff = ctx.game.get_state("difficulty");
    if diff == () { diff = "normal"; }
    let score = ctx.game.get_state("score");
    if score == () { score = 0; }
    ctx.ui.set_text("hud_player_label", "Player: " + name + " | Diff: " + diff + " | Score: " + score.to_string());
    let pct = (score % 10) / 10.0;
    if pct <= 0.0 { pct = 0.2; }
    ctx.ui.set_progress("hud_energy_bar", pct);
}

fn on_start(ctx) {
    refresh_hud(ctx);
    let name = ctx.game.get_state("player_name");
    if name == () { name = "Explorer"; }
    let diff = ctx.game.get_state("difficulty");
    if diff == () { diff = "normal"; }
    ctx.log("ARENA_STARTED:" + name + ":" + diff);
}

fn on_ui_event(ctx, ev) {
    if ev.kind == "click" && ev.id == "btn_pulse" {
        let score = ctx.game.get_state("score");
        if score == () { score = 0; }
        score += 1;
        ctx.game.set_state("score", score);
        refresh_hud(ctx);
        let sun = ctx.world.find_entity("Sun Light");
        if sun > 0 {
            ctx.world.set_light_intensity(sun, 3.5 + (score % 4) * 0.8);
        }
        ctx.log("ARENA_PULSE:" + score.to_string());
    } else if ev.kind == "click" && ev.id == "btn_back_title" {
        ctx.log("ARENA_BACK_TITLE");
        ctx.game.load_scene("title");
    }
}

fn on_update(ctx, dt) {
    orbit_t += dt * 1.6;
    let orb = ctx.world.find_entity("OrbitOrb");
    if orb > 0 {
        let x = orbit_t.cos() * 2.5;
        let z = orbit_t.sin() * 2.5;
        ctx.world.set_position(orb, x, 1.4, z);
    }
    let beacon = ctx.world.find_entity("ArenaBeacon");
    if beacon > 0 && !ctx.input.ui_captured_keyboard() {
        let pos = ctx.world.get_position(beacon);
        let speed = 3.0 * dt;
        let dx = 0.0;
        let dz = 0.0;
        if ctx.input.key_down("KeyA") { dx -= speed; }
        if ctx.input.key_down("KeyD") { dx += speed; }
        if ctx.input.key_down("KeyW") { dz -= speed; }
        if ctx.input.key_down("KeyS") { dz += speed; }
        if dx != 0.0 || dz != 0.0 {
            ctx.world.set_position(beacon, pos[0] + dx, pos[1], pos[2] + dz);
        }
        ctx.world.set_rotation(beacon, 0.0, orbit_t * 0.6, 0.0);
    }
}

fn on_stop(ctx) {
    ctx.log("ARENA_STOPPED");
}
