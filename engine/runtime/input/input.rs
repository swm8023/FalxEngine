//! Cross-platform input events and per-frame `InputState` ECS resource.
//!
//! Normalized across Browser Canvas, Windows Native Editor WebView2/viewport,
//! Win32 `window_proc`, and Android `android_activity` input streams.

use crate::ecs::Resource;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left = 0,
    Right = 1,
    Middle = 2,
}

impl MouseButton {
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "left" | "0" | "lmb" => Some(Self::Left),
            "right" | "1" | "rmb" => Some(Self::Right),
            "middle" | "2" | "mmb" => Some(Self::Middle),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyCode {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Space,
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Home,
    End,
    PageUp,
    PageDown,
    ShiftLeft,
    ShiftRight,
    ControlLeft,
    ControlRight,
    AltLeft,
    AltRight,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
}

impl KeyCode {
    pub fn parse(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        let stripped = trimmed
            .strip_prefix("Key")
            .or_else(|| trimmed.strip_prefix("key_"))
            .unwrap_or(trimmed);
        match stripped.to_ascii_lowercase().as_str() {
            "a" => Some(Self::A),
            "b" => Some(Self::B),
            "c" => Some(Self::C),
            "d" => Some(Self::D),
            "e" => Some(Self::E),
            "f" => Some(Self::F),
            "g" => Some(Self::G),
            "h" => Some(Self::H),
            "i" => Some(Self::I),
            "j" => Some(Self::J),
            "k" => Some(Self::K),
            "l" => Some(Self::L),
            "m" => Some(Self::M),
            "n" => Some(Self::N),
            "o" => Some(Self::O),
            "p" => Some(Self::P),
            "q" => Some(Self::Q),
            "r" => Some(Self::R),
            "s" => Some(Self::S),
            "t" => Some(Self::T),
            "u" => Some(Self::U),
            "v" => Some(Self::V),
            "w" => Some(Self::W),
            "x" => Some(Self::X),
            "y" => Some(Self::Y),
            "z" => Some(Self::Z),
            "0" | "digit0" => Some(Self::Digit0),
            "1" | "digit1" => Some(Self::Digit1),
            "2" | "digit2" => Some(Self::Digit2),
            "3" | "digit3" => Some(Self::Digit3),
            "4" | "digit4" => Some(Self::Digit4),
            "5" | "digit5" => Some(Self::Digit5),
            "6" | "digit6" => Some(Self::Digit6),
            "7" | "digit7" => Some(Self::Digit7),
            "8" | "digit8" => Some(Self::Digit8),
            "9" | "digit9" => Some(Self::Digit9),
            "space" | " " => Some(Self::Space),
            "enter" | "return" => Some(Self::Enter),
            "escape" | "esc" => Some(Self::Escape),
            "backspace" => Some(Self::Backspace),
            "delete" | "del" => Some(Self::Delete),
            "tab" => Some(Self::Tab),
            "arrowleft" | "left" => Some(Self::ArrowLeft),
            "arrowright" | "right" => Some(Self::ArrowRight),
            "arrowup" | "up" => Some(Self::ArrowUp),
            "arrowdown" | "down" => Some(Self::ArrowDown),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            "pageup" => Some(Self::PageUp),
            "pagedown" => Some(Self::PageDown),
            "shiftleft" | "lshift" | "shift" => Some(Self::ShiftLeft),
            "shiftright" | "rshift" => Some(Self::ShiftRight),
            "controlleft" | "lctrl" | "ctrl" | "control" => Some(Self::ControlLeft),
            "controlright" | "rctrl" => Some(Self::ControlRight),
            "altleft" | "lalt" | "alt" => Some(Self::AltLeft),
            "altright" | "ralt" => Some(Self::AltRight),
            "f1" => Some(Self::F1),
            "f2" => Some(Self::F2),
            "f3" => Some(Self::F3),
            "f4" => Some(Self::F4),
            "f5" => Some(Self::F5),
            "f6" => Some(Self::F6),
            "f7" => Some(Self::F7),
            "f8" => Some(Self::F8),
            "f9" => Some(Self::F9),
            "f10" => Some(Self::F10),
            "f11" => Some(Self::F11),
            "f12" => Some(Self::F12),
            _ => None,
        }
    }

    pub fn from_win32_vk(vk: u16) -> Option<Self> {
        match vk {
            0x41 => Some(Self::A),
            0x42 => Some(Self::B),
            0x43 => Some(Self::C),
            0x44 => Some(Self::D),
            0x45 => Some(Self::E),
            0x46 => Some(Self::F),
            0x47 => Some(Self::G),
            0x48 => Some(Self::H),
            0x49 => Some(Self::I),
            0x4A => Some(Self::J),
            0x4B => Some(Self::K),
            0x4C => Some(Self::L),
            0x4D => Some(Self::M),
            0x4E => Some(Self::N),
            0x4F => Some(Self::O),
            0x50 => Some(Self::P),
            0x51 => Some(Self::Q),
            0x52 => Some(Self::R),
            0x53 => Some(Self::S),
            0x54 => Some(Self::T),
            0x55 => Some(Self::U),
            0x56 => Some(Self::V),
            0x57 => Some(Self::W),
            0x58 => Some(Self::X),
            0x59 => Some(Self::Y),
            0x5A => Some(Self::Z),
            0x30 => Some(Self::Digit0),
            0x31 => Some(Self::Digit1),
            0x32 => Some(Self::Digit2),
            0x33 => Some(Self::Digit3),
            0x34 => Some(Self::Digit4),
            0x35 => Some(Self::Digit5),
            0x36 => Some(Self::Digit6),
            0x37 => Some(Self::Digit7),
            0x38 => Some(Self::Digit8),
            0x39 => Some(Self::Digit9),
            0x20 => Some(Self::Space),
            0x0D => Some(Self::Enter),
            0x1B => Some(Self::Escape),
            0x08 => Some(Self::Backspace),
            0x2E => Some(Self::Delete),
            0x09 => Some(Self::Tab),
            0x25 => Some(Self::ArrowLeft),
            0x27 => Some(Self::ArrowRight),
            0x26 => Some(Self::ArrowUp),
            0x28 => Some(Self::ArrowDown),
            0x24 => Some(Self::Home),
            0x23 => Some(Self::End),
            0x21 => Some(Self::PageUp),
            0x22 => Some(Self::PageDown),
            0x10 | 0xA0 => Some(Self::ShiftLeft),
            0xA1 => Some(Self::ShiftRight),
            0x11 | 0xA2 => Some(Self::ControlLeft),
            0xA3 => Some(Self::ControlRight),
            0x12 | 0xA4 => Some(Self::AltLeft),
            0xA5 => Some(Self::AltRight),
            0x70 => Some(Self::F1),
            0x71 => Some(Self::F2),
            0x72 => Some(Self::F3),
            0x73 => Some(Self::F4),
            0x74 => Some(Self::F5),
            0x75 => Some(Self::F6),
            0x76 => Some(Self::F7),
            0x77 => Some(Self::F8),
            0x78 => Some(Self::F9),
            0x79 => Some(Self::F10),
            0x7A => Some(Self::F11),
            0x7B => Some(Self::F12),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PointerId {
    Mouse,
    Touch { id: u64 },
}

impl PointerId {
    pub fn touch(id: u64) -> Self {
        Self::Touch { id }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Started,
    Moved,
    Stationary,
    Ended,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    KeyDown { key: KeyCode },
    KeyUp { key: KeyCode },
    TextInput { text: String },
    PointerMove { x: f32, y: f32 },
    PointerDelta { dx: f32, dy: f32 },
    PointerDown { button: MouseButton, x: f32, y: f32 },
    PointerUp { button: MouseButton, x: f32, y: f32 },
    PointerLeave,
    Wheel { dx: f32, dy: f32 },
    TouchStart { id: u64, x: f32, y: f32 },
    TouchMove { id: u64, x: f32, y: f32 },
    TouchEnd { id: u64, x: f32, y: f32 },
    TouchCancel { id: u64 },
    ViewportResize { width: f32, height: f32, dpi_scale: f32 },
    WindowFocusChanged { focused: bool },
    SafeAreaChanged { top: f32, right: f32, bottom: f32, left: f32 },
    CursorLockChanged { locked: bool },
    FocusLost,
}

/// One touch contact in logical viewport pixels (matching UI computed rects).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchPoint {
    pub id: u64,
    pub start: [f32; 2],
    pub prev_pos: [f32; 2],
    pub pos: [f32; 2],
    pub delta: [f32; 2],
    pub phase: TouchPhase,
    pub captured_by_ui: bool,
}

impl TouchPoint {
    pub fn is_active(&self) -> bool {
        !matches!(self.phase, TouchPhase::Ended | TouchPhase::Cancelled)
    }

    pub fn just_pressed(&self) -> bool {
        self.phase == TouchPhase::Started
    }

    pub fn just_released(&self) -> bool {
        matches!(self.phase, TouchPhase::Ended | TouchPhase::Cancelled)
    }
}

fn primary_pointer_is_touch() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.match_media("(pointer: coarse)").ok().flatten())
            .is_some_and(|query| query.matches())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        cfg!(target_os = "android")
    }
}

#[derive(Resource, Debug, Clone)]
pub struct InputState {
    pub keys_down: HashSet<KeyCode>,
    pub keys_just_pressed: HashSet<KeyCode>,
    pub keys_just_released: HashSet<KeyCode>,
    pub pointer_pos: [f32; 2],
    pub pointer_delta: [f32; 2],
    pub pointer_in_viewport: bool,
    pub pointer_down: [bool; 3],
    pub pointer_just_pressed: [bool; 3],
    pub pointer_just_released: [bool; 3],
    pub wheel_delta: [f32; 2],
    pub text_chars: Vec<char>,
    pub viewport_size: [f32; 2],
    pub dpi_scale: f32,
    pub pointer_captured_by_ui: bool,
    pub keyboard_captured_by_ui: bool,
    pub cursor_locked: bool,
    pub window_focused: bool,
    pub safe_area_insets: crate::window::SafeAreaInsets,
    /// Active held touch contacts in press order, decoupled from mouse state.
    pub touches: Vec<TouchPoint>,
    /// Touch contacts that ended or cancelled during the current frame.
    pub ended_touches: Vec<TouchPoint>,
    pub touch_enabled: bool,
    has_pointer_pos: bool,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            keys_down: HashSet::new(),
            keys_just_pressed: HashSet::new(),
            keys_just_released: HashSet::new(),
            pointer_pos: [0.0, 0.0],
            pointer_delta: [0.0, 0.0],
            pointer_in_viewport: false,
            pointer_down: [false; 3],
            pointer_just_pressed: [false; 3],
            pointer_just_released: [false; 3],
            wheel_delta: [0.0, 0.0],
            text_chars: Vec::new(),
            viewport_size: [1280.0, 720.0],
            dpi_scale: 1.0,
            pointer_captured_by_ui: false,
            keyboard_captured_by_ui: false,
            cursor_locked: false,
            window_focused: true,
            safe_area_insets: crate::window::SafeAreaInsets::default(),
            touches: Vec::new(),
            ended_touches: Vec::new(),
            touch_enabled: primary_pointer_is_touch(),
            has_pointer_pos: false,
        }
    }
}

impl InputState {
    /// Clears transient per-frame edge states and UI capture flags at the start of a frame.
    pub fn begin_frame(&mut self) {
        self.keys_just_pressed.clear();
        self.keys_just_released.clear();
        self.pointer_delta = [0.0, 0.0];
        self.pointer_just_pressed = [false; 3];
        self.pointer_just_released = [false; 3];
        self.wheel_delta = [0.0, 0.0];
        self.text_chars.clear();
        self.pointer_captured_by_ui = false;
        self.keyboard_captured_by_ui = false;
        self.ended_touches.clear();
        for touch in &mut self.touches {
            touch.prev_pos = touch.pos;
            touch.delta = [0.0, 0.0];
            touch.phase = TouchPhase::Stationary;
            touch.captured_by_ui = false;
        }
    }

    pub fn set_viewport(&mut self, width: f32, height: f32, dpi_scale: f32) {
        if width.is_finite() && width > 0.0 && height.is_finite() && height > 0.0 {
            self.viewport_size = [width, height];
        }
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.dpi_scale = dpi_scale;
        }
    }

    pub fn apply_event(&mut self, event: InputEvent) {
        match event {
            InputEvent::KeyDown { key } => {
                if self.keys_down.insert(key) {
                    self.keys_just_pressed.insert(key);
                }
            }
            InputEvent::KeyUp { key } => {
                if self.keys_down.remove(&key) {
                    self.keys_just_released.insert(key);
                }
            }
            InputEvent::TextInput { text } => {
                for ch in text.chars() {
                    if !ch.is_control() {
                        self.text_chars.push(ch);
                    }
                }
            }
            InputEvent::PointerMove { x, y } => {
                self.update_pointer(x, y);
            }
            InputEvent::PointerDelta { dx, dy } => {
                if dx.is_finite() {
                    self.pointer_delta[0] += dx;
                }
                if dy.is_finite() {
                    self.pointer_delta[1] += dy;
                }
            }
            InputEvent::PointerDown { button, x, y } => {
                self.update_pointer(x, y);
                let idx = button.index();
                if !self.pointer_down[idx] {
                    self.pointer_down[idx] = true;
                    self.pointer_just_pressed[idx] = true;
                }
            }
            InputEvent::PointerUp { button, x, y } => {
                self.update_pointer(x, y);
                let idx = button.index();
                if self.pointer_down[idx] {
                    self.pointer_down[idx] = false;
                    self.pointer_just_released[idx] = true;
                }
            }
            InputEvent::PointerLeave => {
                self.pointer_in_viewport = false;
            }
            InputEvent::Wheel { dx, dy } => {
                if dx.is_finite() {
                    self.wheel_delta[0] += dx;
                }
                if dy.is_finite() {
                    self.wheel_delta[1] += dy;
                }
            }
            InputEvent::TouchStart { id, x, y } => {
                if !x.is_finite() || !y.is_finite() || self.touches.iter().any(|t| t.id == id) {
                    return;
                }
                self.touch_enabled = true;
                self.touches.push(TouchPoint {
                    id,
                    start: [x, y],
                    prev_pos: [x, y],
                    pos: [x, y],
                    delta: [0.0, 0.0],
                    phase: TouchPhase::Started,
                    captured_by_ui: false,
                });
            }
            InputEvent::TouchMove { id, x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    return;
                }
                if let Some(touch) = self.touches.iter_mut().find(|t| t.id == id) {
                    touch.delta[0] += x - touch.pos[0];
                    touch.delta[1] += y - touch.pos[1];
                    touch.pos = [x, y];
                    if touch.phase == TouchPhase::Stationary {
                        touch.phase = TouchPhase::Moved;
                    }
                }
            }
            InputEvent::TouchEnd { id, x, y } => {
                if let Some(idx) = self.touches.iter().position(|t| t.id == id) {
                    let mut touch = self.touches.remove(idx);
                    if x.is_finite() && y.is_finite() {
                        touch.delta[0] += x - touch.pos[0];
                        touch.delta[1] += y - touch.pos[1];
                        touch.pos = [x, y];
                    }
                    touch.phase = TouchPhase::Ended;
                    self.ended_touches.push(touch);
                }
            }
            InputEvent::TouchCancel { id } => {
                if let Some(idx) = self.touches.iter().position(|t| t.id == id) {
                    let mut touch = self.touches.remove(idx);
                    touch.phase = TouchPhase::Cancelled;
                    self.ended_touches.push(touch);
                }
            }
            InputEvent::ViewportResize {
                width,
                height,
                dpi_scale,
            } => {
                self.set_viewport(width, height, dpi_scale);
            }
            InputEvent::SafeAreaChanged {
                top,
                right,
                bottom,
                left,
            } => {
                self.safe_area_insets =
                    crate::window::SafeAreaInsets::sanitized(top, right, bottom, left);
            }
            InputEvent::CursorLockChanged { locked } => {
                self.cursor_locked = locked;
                if locked {
                    self.pointer_in_viewport = false;
                }
            }
            InputEvent::WindowFocusChanged { focused } => {
                self.window_focused = focused;
                if !focused {
                    self.release_all_on_focus_lost();
                }
            }
            InputEvent::FocusLost => {
                self.window_focused = false;
                self.release_all_on_focus_lost();
            }
        }
    }

    fn release_all_on_focus_lost(&mut self) {
        for key in self.keys_down.drain() {
            self.keys_just_released.insert(key);
        }
        for idx in 0..3 {
            if self.pointer_down[idx] {
                self.pointer_down[idx] = false;
                self.pointer_just_released[idx] = true;
            }
        }
        for mut touch in self.touches.drain(..) {
            touch.phase = TouchPhase::Cancelled;
            self.ended_touches.push(touch);
        }
        self.cursor_locked = false;
        self.pointer_in_viewport = false;
    }

    fn update_pointer(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        if self.has_pointer_pos {
            self.pointer_delta[0] += x - self.pointer_pos[0];
            self.pointer_delta[1] += y - self.pointer_pos[1];
        }
        self.pointer_pos = [x, y];
        self.has_pointer_pos = true;
        self.pointer_in_viewport = true;
    }

    pub fn is_key_down(&self, key: KeyCode) -> bool {
        self.keys_down.contains(&key)
    }

    pub fn is_key_just_pressed(&self, key: KeyCode) -> bool {
        self.keys_just_pressed.contains(&key)
    }

    pub fn is_key_just_released(&self, key: KeyCode) -> bool {
        self.keys_just_released.contains(&key)
    }

    pub fn is_mouse_down(&self, button: MouseButton) -> bool {
        self.pointer_down[button.index()]
    }

    pub fn is_mouse_just_pressed(&self, button: MouseButton) -> bool {
        self.pointer_just_pressed[button.index()]
    }

    pub fn is_mouse_just_released(&self, button: MouseButton) -> bool {
        self.pointer_just_released[button.index()]
    }

    pub fn shift_down(&self) -> bool {
        self.is_key_down(KeyCode::ShiftLeft) || self.is_key_down(KeyCode::ShiftRight)
    }

    pub fn ctrl_down(&self) -> bool {
        self.is_key_down(KeyCode::ControlLeft) || self.is_key_down(KeyCode::ControlRight)
    }

    pub fn alt_down(&self) -> bool {
        self.is_key_down(KeyCode::AltLeft) || self.is_key_down(KeyCode::AltRight)
    }

    pub fn touch(&self, id: u64) -> Option<&TouchPoint> {
        self.touches.iter().find(|t| t.id == id)
    }

    pub fn ended_touch(&self, id: u64) -> Option<&TouchPoint> {
        self.ended_touches.iter().find(|t| t.id == id)
    }

    pub fn all_touches(&self) -> impl Iterator<Item = &TouchPoint> {
        self.touches.iter().chain(self.ended_touches.iter())
    }

    pub fn is_pointer_captured(&self, pointer: PointerId) -> bool {
        match pointer {
            PointerId::Mouse => self.pointer_captured_by_ui,
            PointerId::Touch { id } => self
                .touch(id)
                .or_else(|| self.ended_touch(id))
                .is_some_and(|t| t.captured_by_ui),
        }
    }

    pub fn any_touch_captured_by_ui(&self) -> bool {
        self.all_touches().any(|t| t.captured_by_ui)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_pointer_touch_and_frame_edge_reset_behave_deterministically() {
        let mut input = InputState::default();
        input.apply_event(InputEvent::KeyDown { key: KeyCode::W });
        input.apply_event(InputEvent::KeyDown { key: KeyCode::W }); // repeat does not re-trigger just_pressed after clear
        assert!(input.is_key_down(KeyCode::W));
        assert!(input.is_key_just_pressed(KeyCode::W));

        input.apply_event(InputEvent::PointerDown {
            button: MouseButton::Left,
            x: 100.0,
            y: 50.0,
        });
        input.apply_event(InputEvent::PointerMove { x: 112.0, y: 55.0 });
        input.apply_event(InputEvent::Wheel { dx: 0.0, dy: -24.0 });
        input.apply_event(InputEvent::TextInput {
            text: "Hi\n!".into(),
        });
        assert_eq!(input.pointer_pos, [112.0, 55.0]);
        assert_eq!(input.pointer_delta, [12.0, 5.0]);
        assert_eq!(input.wheel_delta, [0.0, -24.0]);
        assert_eq!(input.text_chars, vec!['H', 'i', '!']);
        assert!(input.is_mouse_just_pressed(MouseButton::Left));

        input.begin_frame();
        assert!(input.is_key_down(KeyCode::W));
        assert!(!input.is_key_just_pressed(KeyCode::W));
        assert!(input.is_mouse_down(MouseButton::Left));
        assert!(!input.is_mouse_just_pressed(MouseButton::Left));
        assert_eq!(input.pointer_delta, [0.0, 0.0]);
        assert!(input.text_chars.is_empty());

        input.apply_event(InputEvent::FocusLost);
        assert!(!input.is_key_down(KeyCode::W));
        assert!(input.is_key_just_released(KeyCode::W));
        assert!(!input.is_mouse_down(MouseButton::Left));
        assert!(input.is_mouse_just_released(MouseButton::Left));

        // Touch is cleanly decoupled from mouse Left emulation and tracks per-finger delta/phase.
        input.begin_frame();
        input.apply_event(InputEvent::TouchStart {
            id: 7,
            x: 20.0,
            y: 30.0,
        });
        assert!(!input.is_mouse_just_pressed(MouseButton::Left));
        assert!(!input.is_mouse_down(MouseButton::Left));
        assert_eq!(input.touch(7).unwrap().phase, TouchPhase::Started);
        input.begin_frame();
        input.apply_event(InputEvent::TouchMove {
            id: 7,
            x: 28.0,
            y: 35.0,
        });
        assert_eq!(input.touch(7).unwrap().delta, [8.0, 5.0]);
        assert_eq!(input.touch(7).unwrap().phase, TouchPhase::Moved);
        assert_eq!(input.pointer_delta, [0.0, 0.0]);
        input.begin_frame();
        input.apply_event(InputEvent::TouchEnd {
            id: 7,
            x: 30.0,
            y: 36.0,
        });
        assert!(input.touch(7).is_none());
        let ended = input.ended_touch(7).unwrap();
        assert_eq!(ended.phase, TouchPhase::Ended);
        assert_eq!(ended.delta, [2.0, 1.0]);
        assert!(!input.is_mouse_just_released(MouseButton::Left));
    }

    #[test]
    fn key_and_mouse_parsers_and_json_roundtrip() {
        assert_eq!(KeyCode::parse("KeyW"), Some(KeyCode::W));
        assert_eq!(KeyCode::parse("esc"), Some(KeyCode::Escape));
        assert_eq!(KeyCode::parse("ArrowLeft"), Some(KeyCode::ArrowLeft));
        assert_eq!(KeyCode::from_win32_vk(0x1B), Some(KeyCode::Escape));
        assert_eq!(MouseButton::parse("left"), Some(MouseButton::Left));

        let events = vec![
            InputEvent::KeyDown {
                key: KeyCode::Space,
            },
            InputEvent::PointerMove { x: 12.5, y: 34.5 },
            InputEvent::TextInput { text: "你好".into() },
        ];
        let json = serde_json::to_string(&events).unwrap();
        let decoded: Vec<InputEvent> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, events);
    }
}
