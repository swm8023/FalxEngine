// @property ui component(UiDocument)
// Title Scene GameMode script (centralized UE-style Rhai gameplay controller)
let spin_angle = 0.3;
let pulse_timer = 0.0;

fn on_start(ctx) {
    let existing_name = ctx.game.get_state("player_name");
    if existing_name == () {
        ctx.game.set_state("player_name", "Explorer");
        ctx.game.set_state("difficulty", "normal");
        ctx.game.set_state("quality", "High");
        ctx.game.set_state("volume", 60.0);
        ctx.game.set_state("muted", false);
        ctx.game.set_state("score", 0);
    } else {
        ctx.ui.set_input_text("name_input", existing_name);
        let diff = ctx.game.get_state("difficulty");
        if diff != () {
            ctx.ui.set_radio("difficulty_group", diff);
        }
    }
    let beacon = ctx.world.find_entity("BeaconCube");
    if beacon > 0 {
        ctx.world.add_tag(beacon, "beacon");
        ctx.world.set_prop(beacon, "spins", 0);
    }
    ctx.log("TITLE_STARTED");
}

fn on_ui_event(ctx, ev) {
    let kind = ev.kind;
    let id = ev.id;
    if kind == "text_changed" && id == "name_input" {
        ctx.game.set_state("player_name", ev.text);
        ctx.log("EVENT:text_changed:" + ev.text);
    } else if kind == "submitted" && id == "name_input" {
        ctx.game.set_state("player_name", ev.text);
        ctx.log("EVENT:submitted:" + ev.text);
    } else if kind == "selection_changed" && id == "difficulty_group" {
        ctx.game.set_state("difficulty", ev.value);
        ctx.ui.set_text("status_label", "Diff: " + ev.value);
        ctx.log("EVENT:radio:" + ev.value);
    } else if kind == "selection_changed" && id == "quality_dropdown" {
        ctx.game.set_state("quality", ev.value);
        ctx.ui.set_text("status_label", "Quality: " + ev.value);
        ctx.log("EVENT:dropdown:" + ev.value);
    } else if kind == "value_changed" && id == "volume_slider" {
        ctx.game.set_state("volume", ev.value);
        ctx.ui.set_progress("charge_bar", ev.value / 100.0);
        ctx.ui.set_text("status_label", "Vol " + ev.value.to_string() + "%");
        ctx.log("EVENT:slider:" + ev.value.to_string());
    } else if kind == "toggled" && id == "mute_checkbox" {
        ctx.game.set_state("muted", ev.checked);
        ctx.log("EVENT:checkbox:" + ev.checked.to_string());
    } else if kind == "toggled" && id == "hud_toggle" {
        ctx.game.set_state("show_hud", ev.checked);
        ctx.log("EVENT:toggle:" + ev.checked.to_string());
    } else if kind == "click" && id == "btn_open_help" {
        ctx.ui.set_modal_open("help_modal", true);
        ctx.log("EVENT:modal_opened");
    } else if kind == "click" && id == "btn_close_modal" {
        ctx.ui.set_modal_open("help_modal", false);
        ctx.log("EVENT:modal_closed_btn");
    } else if kind == "modal_closed" && id == "help_modal" {
        ctx.log("EVENT:modal_closed");
    } else if kind == "click" && id == "btn_enter_arena" {
        ctx.log("EVENT:enter_arena");
        ctx.game.load_scene("arena");
    }
}

fn on_update(ctx, dt) {
    spin_angle += dt * 1.25;
    let beacon = ctx.world.find_entity("BeaconCube");
    if beacon > 0 {
        ctx.world.set_rotation(beacon, 0.25, spin_angle, 0.0);
        if ctx.input.key_pressed("Space") {
            if !ctx.input.ui_captured_keyboard() {
                pulse_timer = 0.4;
                ctx.log("GAMEPLAY_KEY_SPACE");
            } else {
                ctx.log("UI_CAPTURED_SPACE");
            }
        }
        if pulse_timer > 0.0 {
            pulse_timer -= dt;
            let s = 1.1 + pulse_timer * 0.8;
            ctx.world.set_scale(beacon, s, s, s);
        } else {
            ctx.world.set_scale(beacon, 1.1, 1.1, 1.1);
        }
    }
}

fn on_stop(ctx) {
    ctx.log("TITLE_STOPPED");
}
