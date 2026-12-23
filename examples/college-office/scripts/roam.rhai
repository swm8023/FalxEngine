// @property camera component(Camera)
// @property tour_ui component(UiDocument)
// @property move_speed float = 1.65
// Slot 1 follows the scene camera. The other shots are from cameras.json
// (porcelain, bindings, lamplight, windowGlass, hearth), in world units and radians.
let shots = [];
let selected = 0;
let requested = -1;
let roaming = false;
let dragging = false;
let hidden = false;
let touch_mode = false;

fn on_start(ctx) {
    let home = ctx.world.get_camera();
    shots = [
        ["书桌全景", home.eye, home.look_at, home.fov_y],
        ["茶具与报纸", [-4.784748, 1.171495, 3.533096], [-6.335819, 0.983900, 4.841710], 0.386423],
        ["烫金书脊", [-6.630567, 1.239705, 3.089752], [-7.884064, 1.166032, 4.836158], 0.356186],
        ["彩绘台灯", [-7.365493, 1.288702, 8.270345], [-10.121764, 1.281372, 6.937984], 0.465114],
        ["窗格与庭院", [-9.675, 1.452, 7.16], [-13.144, 2.07, 6.644], 0.79],
        ["壁炉", [-5.539404, 1.152445, 8.935071], [-7.783553, 0.846013, 12.291017], 0.601840],
    ];
    touch_mode = ctx.input.touch_enabled();
}

fn on_ui_event(ctx, ev) {
    if ev.kind != "click" { return; }
    if ev.id == "previous" { requested = (selected + shots.len() - 1) % shots.len(); }
    if ev.id == "next" { requested = (selected + 1) % shots.len(); }
    if ev.id == "home" { requested = 0; }
}

// Bind by press origin, so thumbs can slide out of the circle or cross the screen.
// Input order is stable until release. The center dead zone suppresses thumb drift.
fn stick(ctx, touches, name) {
    let pad = ctx.ui.get_rect(name + "_pad");
    if pad.len() == 0 { return [0.0, 0.0]; }
    let radius = pad[2] * 0.5;
    let cx = pad[0] + radius;
    let cy = pad[1] + radius;
    let knob = name + "_knob";
    let travel = radius - ctx.ui.get_rect(knob)[2] * 0.5;
    for t in touches {
        let sx = t.start[0] - cx;
        let sy = t.start[1] - cy;
        if sx*sx + sy*sy > radius*radius { continue; }
        let x = t.pos[0] - cx;
        let y = t.pos[1] - cy;
        let length = sqrt(x*x + y*y);
        let dead = travel * 0.13;
        if length <= dead { break; }
        let amount = (min(length, travel) - dead) / (travel - dead);
        x *= amount / length;
        y *= amount / length;
        ctx.ui.set_offset(knob, x * travel, y * travel);
        return [x, y];
    }
    ctx.ui.set_offset(knob, 0.0, 0.0);
    return [0.0, 0.0];
}

fn clamp(x, low, high) { min(high, max(low, x)) }

fn axis(input, positive, negative) {
    let v = 0.0;
    if input.key_down(positive) { v += 1.0; }
    if input.key_down(negative) { v -= 1.0; }
    v
}

fn on_update(ctx, dt) {
    let input = ctx.input;
    let touches = input.touches();
    let keyboard = !input.ui_captured_keyboard();
    let step = min(dt, 0.08);
    let side = 0.0;
    let ahead = 0.0;
    let rise = 0.0;
    let speed = ctx.properties.move_speed;
    if keyboard {
        side = axis(input, "D", "A");
        ahead = axis(input, "W", "S");
        rise = axis(input, "E", "Q");
        if input.key_down("ShiftLeft") || input.key_down("ShiftRight") { speed *= 2.5; }
        for i in 0..shots.len() {
            if input.key_pressed("Digit" + (i + 1)) { requested = i; }
        }
        if input.key_pressed("Home") { requested = 0; }
        if input.key_pressed("H") { hidden = !hidden; }
    }
    if input.mouse_pressed("right") {
        dragging = !input.ui_captured_pointer();
    }
    if !input.mouse_down("right") { dragging = false; }
    if !touches.is_empty() {
        touch_mode = true;
        hidden = false;
    } else if dragging || side != 0.0 || ahead != 0.0 || rise != 0.0 {
        touch_mode = false;
    }
    ctx.ui.set_visible("view_bar", !hidden);
    ctx.ui.set_visible("sticks", !hidden && touch_mode);
    ctx.ui.set_visible("keys", !hidden && !touch_mode);

    if requested >= 0 {
        selected = requested;
        requested = -1;
        roaming = false;
        let shot = shots[selected];
        ctx.world.set_camera(shot[1], shot[2], shot[3]);
        ctx.ui.set_text("view_index", "学院书房    0" + (selected + 1) + " / 0" + shots.len());
        ctx.ui.set_text("view_title", shot[0]);
        return;
    }

    let turn = 0.0;
    let tilt = 0.0;
    if touch_mode && !hidden {
        let walk = stick(ctx, touches, "move");
        let look = stick(ctx, touches, "look");
        side += walk[0];
        ahead -= walk[1];
        turn = look[0] * 1.9 * step;
        tilt = -look[1] * 1.45 * step;
    } else if dragging && !input.mouse_pressed("right") && !input.ui_captured_pointer() {
        let delta = input.mouse_delta();
        turn = delta[0] * 0.003;
        tilt = -delta[1] * 0.003;
    }
    if side == 0.0 && ahead == 0.0 && rise == 0.0 && turn == 0.0 && tilt == 0.0 { return; }
    if !roaming {
        roaming = true;
        ctx.ui.set_text("view_title", "自由漫游");
    }

    // Recover the basis from the live pose so every shot can be explored immediately.
    let cam = ctx.world.get_camera();
    let eye = cam.eye;
    let dx = cam.look_at[0] - eye[0];
    let dy = cam.look_at[1] - eye[1];
    let dz = cam.look_at[2] - eye[2];
    let flat = sqrt(dx*dx + dz*dz);
    let distance = sqrt(flat*flat + dy*dy);
    let lens = cam.fov_y / 0.86;
    let yaw = atan(dx, -dz) + turn * lens;
    let pitch = clamp(atan(dy, flat) + tilt * lens, -1.48, 1.48);
    let s = sin(yaw);
    let c = cos(yaw);
    let stride = speed * step * lens / max(1.0, sqrt(side*side + ahead*ahead + rise*rise));
    // Keep the free camera inside the office, with level travel at any pitch.
    eye[0] = clamp(eye[0] + (ahead*s + side*c) * stride, -12.3, -3.0);
    eye[1] = clamp(eye[1] + rise * stride, 0.45, 4.6);
    eye[2] = clamp(eye[2] + (side*s - ahead*c) * stride, 1.7, 13.5);
    let reach = distance * cos(pitch);
    let target = [eye[0] + reach*s, eye[1] + distance*sin(pitch), eye[2] - reach*c];
    ctx.world.set_camera(eye, target, cam.fov_y);
}
