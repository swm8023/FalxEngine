//! The frame view stays intact for UI and on_update. Transient data from
//! sub-tick frames belongs to the next simulation tick, including both hooks.
use crate::input::{InputState, TouchPhase};

#[derive(Default)]
pub(super) struct FixedInput {
    state: Option<InputState>,
    pending: bool,
}

impl FixedInput {
    pub fn get(&self) -> Option<&InputState> {
        self.state.as_ref()
    }

    pub fn collect(&mut self, frame: &InputState) {
        if !self.pending || !frame.window_focused {
            self.state
                .get_or_insert_with(InputState::default)
                .clone_from(frame);
        } else if let Some(prev) = &mut self.state {
            let mut next = frame.clone();
            next.keys_just_pressed
                .extend(prev.keys_just_pressed.drain());
            next.keys_just_released
                .extend(prev.keys_just_released.drain());
            for i in 0..3 {
                next.pointer_just_pressed[i] |= prev.pointer_just_pressed[i];
                next.pointer_just_released[i] |= prev.pointer_just_released[i];
            }
            for i in 0..2 {
                next.pointer_delta[i] += prev.pointer_delta[i];
                next.wheel_delta[i] += prev.wheel_delta[i];
            }
            next.keyboard_captured_by_ui |= prev.keyboard_captured_by_ui;
            next.pointer_captured_by_ui |= prev.pointer_captured_by_ui;
            prev.text_chars.append(&mut next.text_chars);
            next.text_chars = std::mem::take(&mut prev.text_chars);
            for t in &mut next.touches {
                if let Some(old) = prev.touches.iter().find(|old| old.id == t.id)
                    && !t.just_pressed()
                {
                    t.prev_pos = old.prev_pos;
                    t.delta = [t.pos[0] - old.prev_pos[0], t.pos[1] - old.prev_pos[1]];
                    if old.just_pressed() {
                        t.phase = TouchPhase::Started;
                    } else if t.delta != [0.; 2] {
                        t.phase = TouchPhase::Moved;
                    }
                    t.captured_by_ui |= old.captured_by_ui;
                }
            }
            prev.ended_touches.append(&mut next.ended_touches);
            next.ended_touches = std::mem::take(&mut prev.ended_touches);
            *prev = next;
        }
        self.pending = true;
    }

    pub fn consume(&mut self) {
        if self.pending
            && let Some(i) = &mut self.state
        {
            // Preserve UI capture and held state across catch-up ticks.
            i.keys_just_pressed.clear();
            i.keys_just_released.clear();
            i.pointer_just_pressed = [false; 3];
            i.pointer_just_released = [false; 3];
            i.pointer_delta = [0.; 2];
            i.wheel_delta = [0.; 2];
            i.text_chars.clear();
            i.ended_touches.clear();
            for t in &mut i.touches {
                t.prev_pos = t.pos;
                t.delta = [0.; 2];
                t.phase = TouchPhase::Stationary;
            }
        }
        self.pending = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{InputEvent, KeyCode};

    #[test]
    fn sub_tick_edges_and_deltas_survive_once_with_ui_capture() {
        let mut q = FixedInput::default();
        let mut i = InputState::default();
        i.apply_event(InputEvent::KeyDown { key: KeyCode::D });
        i.pointer_delta = [1., 2.];
        i.keyboard_captured_by_ui = true;
        q.collect(&i);
        i.begin_frame();
        i.apply_event(InputEvent::KeyUp { key: KeyCode::D });
        i.pointer_delta = [1., 3.];
        q.collect(&i);
        let state = q.get().unwrap();
        assert!(state.keys_just_pressed.contains(&KeyCode::D));
        assert!(state.keys_just_released.contains(&KeyCode::D));
        assert!(!state.is_key_down(KeyCode::D));
        assert_eq!(state.pointer_delta, [2., 5.]);
        q.consume();
        let state = q.get().unwrap();
        assert!(state.keys_just_pressed.is_empty() && state.keys_just_released.is_empty());
        assert_eq!(state.pointer_delta, [0.; 2]);
        assert!(state.keyboard_captured_by_ui);
    }
}
