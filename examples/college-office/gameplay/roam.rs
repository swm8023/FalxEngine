// @property camera component(Camera)
// @property tour_ui component(UiDocument)
// @property move_speed float = 1.65
use falx_runtime::{
    fileloader::cooked::UiVal,
    foundation::{CameraPose, Error, Result, math::Vec3},
    gameplay::{GameplayContext, GameplayHost},
    input::{KeyCode::*, MouseButton, TouchPoint},
    scene::Camera,
    ui::{UiComputedNode, UiEvent, UiNode},
};

#[derive(Default)]
pub struct Behavior {
    home: Option<CameraPose>,
    selected: usize,
    requested: Option<usize>,
    roaming: bool,
    dragging: bool,
    hidden: bool,
    touch_mode: bool,
}

// The first view uses the scene's live camera. The rest are in world units and radians.
const TITLES: [&str; 6] = [
    "书桌全景",
    "茶具与报纸",
    "烫金书脊",
    "彩绘台灯",
    "窗格与庭院",
    "壁炉",
];
const SHOTS: [([f32; 3], [f32; 3], f32); 5] = [
    (
        [-4.784748, 1.171495, 3.533096],
        [-6.335819, 0.983900, 4.841710],
        0.386423,
    ),
    (
        [-6.630567, 1.239705, 3.089752],
        [-7.884064, 1.166032, 4.836158],
        0.356186,
    ),
    (
        [-7.365493, 1.288702, 8.270345],
        [-10.121764, 1.281372, 6.937984],
        0.465114,
    ),
    ([-9.675, 1.452, 7.16], [-13.144, 2.07, 6.644], 0.79),
    (
        [-5.539404, 1.152445, 8.935071],
        [-7.783553, 0.846013, 12.291017],
        0.601840,
    ),
];

fn camera(ctx: &GameplayContext<'_>) -> Result<(falx_runtime::ecs::Entity, CameraPose)> {
    ctx.bound_entity("camera")
        .and_then(|entity| {
            ctx.world
                .ecs
                .get::<Camera>(entity)
                .map(|cam| (entity, cam.pose))
        })
        .ok_or_else(|| Error("Tour camera is missing".into()))
}

// A thumb remains assigned to its original pad even after it crosses the screen.
fn stick(ctx: &mut GameplayContext<'_>, touches: &[TouchPoint], pad: &str, knob: &str) -> [f32; 2] {
    let rect = |id| {
        ctx.ui_entity(id)
            .and_then(|e| ctx.world.ecs.get::<UiComputedNode>(e))
            .filter(|node| node.visible)
            .map(|n| n.rect())
    };
    let (Some([left, top, width, _]), Some([_, _, knob_width, _])) = (rect(pad), rect(knob)) else {
        return [0.; 2];
    };
    let radius = width * 0.5;
    let travel = (width - knob_width) * 0.5;
    let (cx, cy) = (left + radius, top + radius);
    let mut out = [0.; 2];
    if let Some(t) = touches
        .iter()
        .find(|t| (t.start[0] - cx).hypot(t.start[1] - cy) <= radius)
    {
        let (x, y) = (t.pos[0] - cx, t.pos[1] - cy);
        let len = x.hypot(y);
        let dead = travel * 0.13;
        if travel > 0. && len > dead {
            let k = (len.min(travel) - dead) / (travel - dead) / len;
            out = [x * k, y * k];
        }
    }
    if let Some(e) = ctx.ui_entity(knob)
        && let Some(mut n) = ctx.world.ecs.get_mut::<UiNode>(e)
    {
        n.left = UiVal::Px(out[0] * travel);
        n.top = UiVal::Px(out[1] * travel);
    }
    out
}

impl GameplayHost for Behavior {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        self.home = Some(camera(ctx)?.1);
        self.touch_mode = ctx.input().touch_enabled;
        Ok(())
    }
    fn on_ui_event(&mut self, _ctx: &mut GameplayContext<'_>, event: &UiEvent) -> Result<()> {
        if let UiEvent::Click { id, .. } = event {
            let n = TITLES.len();
            self.requested = match id.as_str() {
                "previous" => Some((self.selected + n - 1) % n),
                "next" => Some((self.selected + 1) % n),
                "home" => Some(0),
                _ => self.requested,
            }
        }
        Ok(())
    }
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        let step = dt.min(0.08);
        let input = ctx.input();
        let mut speed = ctx.properties["move_speed"].as_f64().unwrap() as f32;
        let (mut side, mut ahead, mut rise) = (0., 0., 0.);
        if !input.keyboard_captured_by_ui {
            let axis = |p, n| (input.is_key_down(p) as i8 - input.is_key_down(n) as i8) as f32;
            side = axis(D, A);
            ahead = axis(W, S);
            rise = axis(E, Q);
            if input.is_key_down(ShiftLeft) || input.is_key_down(ShiftRight) {
                speed *= 2.5;
            }
            for (i, key) in [Digit1, Digit2, Digit3, Digit4, Digit5, Digit6]
                .into_iter()
                .enumerate()
            {
                if input.is_key_just_pressed(key) {
                    self.requested = Some(i);
                }
            }
            if input.is_key_just_pressed(Home) {
                self.requested = Some(0);
            }
            if input.is_key_just_pressed(H) {
                self.hidden = !self.hidden;
            }
        }
        let pressed = input.is_mouse_just_pressed(MouseButton::Right);
        if pressed {
            self.dragging = !input.pointer_captured_by_ui
        }
        if !input.is_mouse_down(MouseButton::Right) {
            self.dragging = false
        }
        if !input.touches.is_empty() {
            self.touch_mode = true;
            self.hidden = false;
        } else if self.dragging || side != 0. || ahead != 0. || rise != 0. {
            self.touch_mode = false;
        }
        let drag = self.dragging && !pressed && !input.pointer_captured_by_ui;
        let delta = input.pointer_delta;
        let touches = input.touches.clone();
        ctx.set_visible("view_bar", !self.hidden);
        ctx.set_visible("sticks", !self.hidden && self.touch_mode);
        ctx.set_visible("keys", !self.hidden && !self.touch_mode);
        let (entity, mut pose) = camera(ctx)?;
        if let Some(i) = self.requested.take() {
            self.selected = i;
            self.roaming = false;
            if i == 0 {
                pose = self.home.unwrap()
            } else {
                (pose.eye, pose.look_at, pose.fov_y) = SHOTS[i - 1];
            }
            ctx.world.ecs.get_mut::<Camera>(entity).unwrap().pose = pose;
            ctx.set_text(
                "view_index",
                format!("学院书房    {:02} / {:02}", i + 1, TITLES.len()),
            );
            ctx.set_text("view_title", TITLES[i]);
            return Ok(());
        }
        let (turn, tilt) = if self.touch_mode && !self.hidden {
            let walk = stick(ctx, &touches, "move_pad", "move_knob");
            let look = stick(ctx, &touches, "look_pad", "look_knob");
            side += walk[0];
            ahead -= walk[1];
            (look[0] * 1.9 * step, -look[1] * 1.45 * step)
        } else if drag {
            (delta[0] * 0.003, -delta[1] * 0.003)
        } else {
            (0., 0.)
        };
        if side == 0. && ahead == 0. && rise == 0. && turn == 0. && tilt == 0. {
            return Ok(());
        }
        if !self.roaming {
            self.roaming = true;
            ctx.set_text("view_title", "自由漫游");
        }
        let eye = Vec3::from(pose.eye);
        let dir = Vec3::from(pose.look_at) - eye;
        let lens = pose.fov_y / 0.86;
        let yaw = dir.x.atan2(-dir.z) + turn * lens;
        let pitch = (dir.y.atan2(dir.x.hypot(dir.z)) + tilt * lens).clamp(-1.48, 1.48);
        let (s, c) = yaw.sin_cos();
        let movement =
            Vec3::new(ahead * s + side * c, rise, side * s - ahead * c).clamp_length_max(1.);
        let eye = (eye + movement * speed * step * lens)
            .clamp(Vec3::new(-12.3, 0.45, 1.7), Vec3::new(-3., 4.6, 13.5));
        pose.eye = eye.to_array();
        pose.look_at = (eye
            + dir.length() * Vec3::new(s * pitch.cos(), pitch.sin(), -c * pitch.cos()))
        .to_array();
        if pose.valid() {
            ctx.world.ecs.get_mut::<Camera>(entity).unwrap().pose = pose;
        }
        Ok(())
    }
}
