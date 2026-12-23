// @property ui component(UiDocument)
use falx_runtime::{
    foundation::Result,
    gameplay::{GameplayContext, GameplayHost, GameplayProps, GameplayTags, GameplayValue as V},
    input::KeyCode,
    scene::LocalTransform,
    ui::{UiEvent, UiModal, UiRadioGroup, UiTextInput},
};

#[derive(Default)]
pub struct Behavior {
    spin: f32,
    pulse: f32,
}
impl GameplayHost for Behavior {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        self.spin = 0.3;
        if let Some(name) = ctx.instance.get("player_name").and_then(V::as_str) {
            if let Some(e) = ctx.ui_entity("name_input")
                && let Some(mut field) = ctx.world.ecs.get_mut::<UiTextInput>(e)
            {
                field.value = name.to_owned();
                field.caret = field.char_len();
                field.selection_anchor = None;
            }
            if let Some(diff) = ctx.instance.get("difficulty").and_then(V::as_str)
                && let Some(e) = ctx.ui_entity("difficulty_group")
                && let Some(mut radio) = ctx.world.ecs.get_mut::<UiRadioGroup>(e)
            {
                radio.selected = diff.to_owned()
            }
        } else {
            for (name, value) in [
                ("player_name", V::String("Explorer".into())),
                ("difficulty", V::String("normal".into())),
                ("quality", V::String("High".into())),
                ("volume", V::Float(60.)),
                ("muted", V::Bool(false)),
                ("score", V::Int(0)),
            ] {
                ctx.instance.set(name, value);
            }
        }
        if let Some(e) = ctx.find_entity("BeaconCube") {
            let mut entity = ctx.world.ecs.entity_mut(e);
            entity
                .entry::<GameplayTags>()
                .or_default()
                .get_mut()
                .add("beacon");
            entity
                .entry::<GameplayProps>()
                .or_default()
                .get_mut()
                .set("spins", V::Int(0));
        }
        ctx.log("TITLE_STARTED");
        Ok(())
    }
    fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, ev: &UiEvent) -> Result<()> {
        use UiEvent::*;
        match ev {
            TextChanged { id, text, .. } | Submitted { id, text, .. } if id == "name_input" => {
                ctx.instance.set("player_name", V::String(text.clone()));
                let action = if matches!(ev, Submitted { .. }) {
                    "submitted"
                } else {
                    "text_changed"
                };
                ctx.log(format!("EVENT:{action}:{text}"));
            }
            SelectionChanged { id, value, .. } => {
                let (key, label, action) = match id.as_str() {
                    "difficulty_group" => ("difficulty", "Diff", "radio"),
                    "quality_dropdown" => ("quality", "Quality", "dropdown"),
                    _ => return Ok(()),
                };
                ctx.instance.set(key, V::String(value.clone()));
                ctx.set_text("status_label", format!("{label}: {value}"));
                ctx.log(format!("EVENT:{action}:{value}"));
            }
            ValueChanged { id, value, .. } if id == "volume_slider" => {
                ctx.instance.set("volume", V::Float(*value as f64));
                ctx.set_progress("charge_bar", value / 100.);
                ctx.set_text("status_label", format!("Vol {value}%"));
                ctx.log(format!("EVENT:slider:{value}"));
            }
            Toggled { id, checked, .. } => {
                let (key, action) = match id.as_str() {
                    "mute_checkbox" => ("muted", "checkbox"),
                    "hud_toggle" => ("show_hud", "toggle"),
                    _ => return Ok(()),
                };
                ctx.instance.set(key, V::Bool(*checked));
                ctx.log(format!("EVENT:{action}:{checked}"));
            }
            Click { id, .. } if id == "btn_open_help" || id == "btn_close_modal" => {
                let open = id == "btn_open_help";
                if let Some(e) = ctx.ui_entity("help_modal")
                    && let Some(mut modal) = ctx.world.ecs.get_mut::<UiModal>(e)
                {
                    modal.open = open;
                }
                ctx.log(if open {
                    "EVENT:modal_opened"
                } else {
                    "EVENT:modal_closed_btn"
                });
            }
            ModalClosed { id, .. } if id == "help_modal" => ctx.log("EVENT:modal_closed"),
            Click { id, .. } if id == "btn_enter_arena" => {
                ctx.log("EVENT:enter_arena");
                ctx.load_scene("arena");
            }
            _ => (),
        }
        Ok(())
    }
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        self.spin += dt * 1.25;
        if let Some(e) = ctx.find_entity("BeaconCube") {
            if ctx.input().is_key_just_pressed(KeyCode::Space) {
                if ctx.input().keyboard_captured_by_ui {
                    ctx.log("UI_CAPTURED_SPACE")
                } else {
                    self.pulse = 0.4;
                    ctx.log("GAMEPLAY_KEY_SPACE")
                }
            }
            self.pulse = (self.pulse - dt).max(0.);
            if let Some(mut beacon) = ctx.world.ecs.get_mut::<LocalTransform>(e) {
                beacon.0.rotation = [0.25, self.spin, 0.];
                beacon.0.scale = [1.1 + self.pulse * 0.8; 3];
            }
        }
        Ok(())
    }
    fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        ctx.log("TITLE_STOPPED");
        Ok(())
    }
}
