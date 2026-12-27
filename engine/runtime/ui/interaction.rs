//! Reverse Z-order UI hit-testing, modal barrier enforcement, focus management,
//! mainstream widget state machines, `UiEvent` emission, and `InputState` capture flags.

use crate::ecs::{ChildOf, EcsWorld, Entity, Resource};
use crate::fileloader::cooked::UiHitTestMode;
use crate::input::{InputState, KeyCode, MouseButton, PointerId, TouchPhase};
use crate::ui::components::{
    ScrollDragAxis, UiBackgroundColor, UiButton, UiCheckbox, UiComputedNode, UiDropdown, UiEvent,
    UiEventQueue, UiHitTest, UiId, UiIdIndex, UiInteraction, UiModal, UiRadioButton, UiRadioGroup,
    UiScrollPosition, UiScrollView, UiSlider, UiTextInput, UiToggle,
};
use crate::ui::stack::{UiStack, build_ui_stack};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerCaptureKind {
    Pressed,
    Slider,
    Scrollbar,
    TouchScroll {
        start_pointer: [f32; 2],
        start_scroll: [f32; 2],
        dragging: bool,
    },
    Backdrop,
    Opaque,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerCapture {
    pub entity: Entity,
    pub kind: PointerCaptureKind,
}

/// Tracks focused, hovered, and actively captured UI entities across frames.
#[derive(Resource, Clone, Debug, Default)]
pub struct UiFocus {
    pub focused_entity: Option<Entity>,
    pub focused_text_input: Option<Entity>,
    pub hovered_entity: Option<Entity>,
    pub active_slider: Option<Entity>,
    pub active_scroll: Option<Entity>,
    pub pressed_entity: Option<Entity>,
    pub pointer_captures: HashMap<PointerId, PointerCapture>,
    known_touches: HashSet<u64>,
}

impl UiFocus {
    /// Removes all focus, hover, and pointer capture references to despawned/unmounted entities.
    pub fn purge_entities(&mut self, removed: &HashSet<Entity>) {
        if self.focused_entity.is_some_and(|e| removed.contains(&e)) {
            self.focused_entity = None;
        }
        if self
            .focused_text_input
            .is_some_and(|e| removed.contains(&e))
        {
            self.focused_text_input = None;
        }
        if self.hovered_entity.is_some_and(|e| removed.contains(&e)) {
            self.hovered_entity = None;
        }
        if self.active_slider.is_some_and(|e| removed.contains(&e)) {
            self.active_slider = None;
        }
        if self.active_scroll.is_some_and(|e| removed.contains(&e)) {
            self.active_scroll = None;
        }
        if self.pressed_entity.is_some_and(|e| removed.contains(&e)) {
            self.pressed_entity = None;
        }
        self.pointer_captures
            .retain(|_, cap| !removed.contains(&cap.entity));
    }
}

const SCROLLBAR_HIT_THICKNESS: f32 = 12.0;
const WHEEL_SCROLL_STEP_PX: f32 = 36.0;
const TOUCH_SCROLL_SLOP_PX: f32 = 4.0;
const TOUCH_PROMOTE_SCROLL_SLOP_PX: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default)]
struct HitResult {
    target: Option<Entity>,
    scroll_view: Option<Entity>,
    captured: bool,
}

/// Programmatically moves keyboard focus to `target` (or clears focus when `None`),
/// emitting `FocusLost` / `FocusGained` events and keeping `UiTextInput.focused` synchronized.
pub fn set_ui_focus(world: &mut EcsWorld, target: Option<Entity>) -> Vec<UiEvent> {
    if !world.contains_resource::<UiFocus>() {
        world.insert_resource(UiFocus::default());
    }
    let mut focus = world.remove_resource::<UiFocus>().unwrap_or_default();
    let mut events = Vec::new();
    let validated = target.filter(|&e| {
        world.entities().contains(e)
            && is_interactive_widget(world, e)
            && !is_widget_disabled(world, e)
    });
    apply_focus_change(world, &mut focus, validated, &mut events);
    world.insert_resource(focus);
    if !events.is_empty()
        && let Some(mut queue) = world.get_resource_mut::<UiEventQueue>()
    {
        queue.events.extend(events.iter().cloned());
    }
    events
}

/// Runs one UI interaction frame:
/// 1. Builds `UiStack` in Z-order (respecting `UiGlobalZIndex`, `UiZIndex`, `UiHitTestMode::Ignore`, and open `UiModal`).
/// 2. Processes multi-pointer interactions (`PointerId::Mouse` and independent `PointerId::Touch`),
///    hover enter/exit, wheel & touch-drag scrolling, open dropdown popups, slider/scrollbar drags,
///    widget clicks/toggles/radios, `Tab`/`Shift+Tab` + `Enter`/`Space` focus navigation,
///    `TextInput` keyboard editing, and modal close.
/// 3. Writes `InputState.pointer_captured_by_ui`, per-touch `captured_by_ui`, and `keyboard_captured_by_ui`.
/// 4. Replaces `UiEventQueue.events` with the current frame's emitted `UiEvent`s and returns them.
pub fn process_ui_interaction(world: &mut EcsWorld, dt: f32) -> Vec<UiEvent> {
    if !world.contains_resource::<UiFocus>() {
        world.insert_resource(UiFocus::default());
    }
    if !world.contains_resource::<UiEventQueue>() {
        world.insert_resource(UiEventQueue::default());
    }

    let stack = build_ui_stack(world);
    world.insert_resource(stack.clone());

    let Some(input) = world.get_resource::<InputState>().cloned() else {
        if let Some(mut queue) = world.get_resource_mut::<UiEventQueue>() {
            queue.events.clear();
        }
        return Vec::new();
    };

    let mut focus = world.remove_resource::<UiFocus>().unwrap_or_default();
    let mut events = Vec::new();
    let mut mouse_captured = false;
    let mut keyboard_captured = false;

    sanitize_focus(world, &stack, &mut focus, &mut events);

    let min_index = stack.active_modal_start_index.unwrap_or(0);
    if stack.active_modal.is_some() {
        // An open modal's scrim captures pointer, wheel, and keyboard input.
        mouse_captured = true;
        keyboard_captured = true;
    }

    let [px, py] = input.pointer_pos;
    let left_down = input.is_mouse_down(MouseButton::Left);
    let left_pressed = input.is_mouse_just_pressed(MouseButton::Left);
    let left_released = input.is_mouse_just_released(MouseButton::Left);
    let mouse_hit_allowed = !input.cursor_locked && input.pointer_in_viewport;

    // 1. Mouse open-dropdown hover/click & active drag continuation.
    let mut dropdown_consumed_mouse = false;
    if mouse_hit_allowed {
        let (hovered_dd, consumed) =
            process_open_dropdowns(world, &stack, px, py, left_pressed, true, &mut events);
        if hovered_dd {
            mouse_captured = true;
        }
        dropdown_consumed_mouse = consumed;
    } else {
        for &dd_entity in &stack.open_dropdowns {
            if let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity) {
                dd.hovered_option = None;
            }
        }
    }

    if input.cursor_locked {
        release_pointer_capture(world, &mut focus, PointerId::Mouse);
    }

    let mouse_hit = if mouse_hit_allowed {
        hit_test_point(world, &stack, px, py)
    } else {
        HitResult {
            target: None,
            scroll_view: None,
            captured: stack.active_modal.is_some(),
        }
    };
    if mouse_hit.captured {
        mouse_captured = true;
    }

    // 2. Mouse hover enter/exit transitions.
    let next_hovered = if mouse_hit_allowed && !dropdown_consumed_mouse {
        mouse_hit.target.filter(|&e| !is_widget_disabled(world, e))
    } else {
        None
    };
    if focus.hovered_entity != next_hovered {
        if let Some(prev) = focus.hovered_entity
            && world.entities().contains(prev)
        {
            events.push(UiEvent::HoverExit {
                id: entity_ui_id(world, prev),
                entity: prev,
            });
        }
        if let Some(next) = next_hovered {
            events.push(UiEvent::HoverEnter {
                id: entity_ui_id(world, next),
                entity: next,
            });
        }
        focus.hovered_entity = next_hovered;
    }

    // 3. Mouse wheel scrolling on the topmost hovered ScrollView above any modal barrier.
    if mouse_hit_allowed
        && (input.wheel_delta[0].abs() > f32::EPSILON || input.wheel_delta[1].abs() > f32::EPSILON)
        && let Some(scroll_entity) = mouse_hit.scroll_view
        && let Some(sv) = world.get::<UiScrollView>(scroll_entity).copied()
    {
        mouse_captured = true;
        if let Some(mut sp) = world.get_mut::<UiScrollPosition>(scroll_entity) {
            if sv.scroll_x {
                sp.x = (sp.x - input.wheel_delta[0] * WHEEL_SCROLL_STEP_PX).clamp(0.0, sp.max_x);
            }
            if sv.scroll_y {
                sp.y = (sp.y - input.wheel_delta[1] * WHEEL_SCROLL_STEP_PX).clamp(0.0, sp.max_y);
            }
        }
    }

    // 4. Mouse right/middle PointerDown & PointerUp events.
    if mouse_hit_allowed
        && let Some(target) = mouse_hit.target
        && !is_widget_disabled(world, target)
    {
        for button in [MouseButton::Right, MouseButton::Middle] {
            if input.is_mouse_just_pressed(button) {
                events.push(UiEvent::PointerDown {
                    id: entity_ui_id(world, target),
                    entity: target,
                    pointer: PointerId::Mouse,
                    button: Some(button),
                    pos: [px, py],
                });
            }
            if input.is_mouse_just_released(button) {
                events.push(UiEvent::PointerUp {
                    id: entity_ui_id(world, target),
                    entity: target,
                    pointer: PointerId::Mouse,
                    button: Some(button),
                    pos: [px, py],
                });
            }
        }
    }

    // 5. Mouse Left pointer state machine.
    if left_pressed && mouse_hit_allowed && !dropdown_consumed_mouse {
        if handle_pointer_down(
            world,
            &stack,
            &mut focus,
            PointerId::Mouse,
            Some(MouseButton::Left),
            [px, py],
            false,
            &mut events,
        ) {
            mouse_captured = true;
        }
    } else if left_down
        && !left_released
        && !input.cursor_locked
        && handle_pointer_move_active(
            world,
            &stack,
            &mut focus,
            PointerId::Mouse,
            [px, py],
            [px, py],
            &mut events,
        )
    {
        mouse_captured = true;
    }

    if left_released {
        let cancelled = input.cursor_locked || !input.window_focused;
        if handle_pointer_up(
            world,
            &stack,
            &mut focus,
            PointerId::Mouse,
            Some(MouseButton::Left),
            [px, py],
            cancelled,
            mouse_hit_allowed,
            &mut events,
        ) {
            mouse_captured = true;
        }
    } else if !left_down && focus.pointer_captures.contains_key(&PointerId::Mouse) {
        release_pointer_capture(world, &mut focus, PointerId::Mouse);
    }

    // 6. Independent multi-touch pointer state machines (decoupled from mouse state).
    let mut touch_captures: HashMap<u64, bool> = HashMap::new();
    for touch in &input.touches {
        let pointer = PointerId::Touch { id: touch.id };
        let is_new = focus.known_touches.insert(touch.id) || touch.phase == TouchPhase::Started;
        let captured = if is_new {
            let (hit_dd, consumed) = process_open_dropdowns(
                world,
                &stack,
                touch.pos[0],
                touch.pos[1],
                true,
                false,
                &mut events,
            );
            if consumed {
                true
            } else {
                let c = handle_pointer_down(
                    world,
                    &stack,
                    &mut focus,
                    pointer,
                    None,
                    touch.pos,
                    true,
                    &mut events,
                );
                c || hit_dd
            }
        } else {
            handle_pointer_move_active(
                world,
                &stack,
                &mut focus,
                pointer,
                touch.start,
                touch.pos,
                &mut events,
            )
        };
        touch_captures.insert(touch.id, captured);
    }

    for touch in &input.ended_touches {
        let pointer = PointerId::Touch { id: touch.id };
        let was_known = focus.known_touches.remove(&touch.id);
        let cancelled = touch.phase == TouchPhase::Cancelled;
        let mut captured = false;
        if !was_known && !cancelled {
            let (hit_dd, consumed) = process_open_dropdowns(
                world,
                &stack,
                touch.start[0],
                touch.start[1],
                true,
                false,
                &mut events,
            );
            if consumed {
                captured = true;
            } else {
                captured = handle_pointer_down(
                    world,
                    &stack,
                    &mut focus,
                    pointer,
                    None,
                    touch.start,
                    true,
                    &mut events,
                ) || hit_dd;
            }
        }
        if handle_pointer_up(
            world,
            &stack,
            &mut focus,
            pointer,
            None,
            touch.pos,
            cancelled,
            true,
            &mut events,
        ) {
            captured = true;
        }
        touch_captures.insert(touch.id, captured);
    }

    // Reconcile legacy single-pointer convenience fields on UiFocus.
    sync_legacy_focus_fields(&mut focus);

    // 7. Update UiInteraction states for all stacked visible nodes.
    let pressed_set: HashSet<Entity> = focus
        .pointer_captures
        .values()
        .filter(|cap| {
            matches!(
                cap.kind,
                PointerCaptureKind::Pressed | PointerCaptureKind::Slider
            )
        })
        .map(|cap| cap.entity)
        .collect();
    for &entity in &stack.entities {
        let next_state = if is_widget_disabled(world, entity) {
            UiInteraction::Disabled
        } else if pressed_set.contains(&entity)
            || (left_down
                && mouse_hit_allowed
                && mouse_hit.target == Some(entity)
                && is_interactive_widget(world, entity))
        {
            UiInteraction::Pressed
        } else if focus.hovered_entity == Some(entity) {
            UiInteraction::Hovered
        } else {
            UiInteraction::None
        };
        if let Some(mut inter) = world.get_mut::<UiInteraction>(entity)
            && *inter != next_state
        {
            *inter = next_state;
        }
    }

    // 8. Keyboard navigation (`Tab`/`Shift+Tab`), focused `TextInput`, focused widget activation,
    //    and topmost open `UiModal` Esc close.
    let shift = input.is_key_down(KeyCode::ShiftLeft) || input.is_key_down(KeyCode::ShiftRight);
    let ctrl = input.is_key_down(KeyCode::ControlLeft) || input.is_key_down(KeyCode::ControlRight);

    let mut tab_consumed = false;
    if input.is_key_just_pressed(KeyCode::Tab) {
        let focusables: Vec<Entity> = stack.entities[min_index..]
            .iter()
            .copied()
            .filter(|&e| is_focusable_widget(world, &stack, e))
            .collect();
        if !focusables.is_empty() {
            keyboard_captured = true;
            tab_consumed = true;
            let len = focusables.len();
            let next_idx = match focus
                .focused_entity
                .and_then(|fe| focusables.iter().position(|&e| e == fe))
            {
                Some(idx) if shift => (idx + len - 1) % len,
                Some(idx) => (idx + 1) % len,
                None if shift => len - 1,
                None => 0,
            };
            apply_focus_change(world, &mut focus, Some(focusables[next_idx]), &mut events);
        }
    }

    if !tab_consumed {
        if let Some(ti_entity) = focus.focused_text_input {
            keyboard_captured = true;
            let mut text_changed = false;
            let mut submitted = false;
            let mut blurred = false;
            let mut new_value = String::new();

            if let Some(mut ti) = world.get_mut::<UiTextInput>(ti_entity) {
                ti.clamp_caret();
                ti.caret_blink = (ti.caret_blink + dt.max(0.0)) % 1.0;

                if input.is_key_just_pressed(KeyCode::Escape) {
                    blurred = true;
                } else {
                    if ctrl && input.is_key_just_pressed(KeyCode::A) {
                        let len = ti.char_len();
                        if len > 0 {
                            ti.selection_anchor = Some(0);
                            ti.caret = len;
                        }
                    }
                    if input.is_key_just_pressed(KeyCode::ArrowLeft) {
                        move_caret(&mut ti, -1, shift);
                    }
                    if input.is_key_just_pressed(KeyCode::ArrowRight) {
                        move_caret(&mut ti, 1, shift);
                    }
                    if input.is_key_just_pressed(KeyCode::Home) {
                        move_caret_to(&mut ti, 0, shift);
                    }
                    if input.is_key_just_pressed(KeyCode::End) {
                        let end = ti.char_len();
                        move_caret_to(&mut ti, end, shift);
                    }
                    if input.is_key_just_pressed(KeyCode::Backspace) {
                        if delete_selection(&mut ti) {
                            text_changed = true;
                        } else if ti.caret > 0 {
                            let start = ti.byte_offset_for_char(ti.caret - 1);
                            let end = ti.byte_offset_for_char(ti.caret);
                            ti.value.replace_range(start..end, "");
                            ti.caret -= 1;
                            ti.caret_blink = 0.0;
                            text_changed = true;
                        }
                    }
                    if input.is_key_just_pressed(KeyCode::Delete) {
                        if delete_selection(&mut ti) {
                            text_changed = true;
                        } else if ti.caret < ti.char_len() {
                            let start = ti.byte_offset_for_char(ti.caret);
                            let end = ti.byte_offset_for_char(ti.caret + 1);
                            ti.value.replace_range(start..end, "");
                            ti.caret_blink = 0.0;
                            text_changed = true;
                        }
                    }
                    if !ctrl {
                        for &ch in &input.text_chars {
                            if ch.is_control() {
                                continue;
                            }
                            if delete_selection(&mut ti) {
                                text_changed = true;
                            }
                            if ti.max_len.is_none_or(|limit| ti.char_len() < limit) {
                                let byte_pos = ti.byte_offset_for_char(ti.caret);
                                ti.value.insert(byte_pos, ch);
                                ti.caret += 1;
                                ti.caret_blink = 0.0;
                                text_changed = true;
                            }
                        }
                    }
                    if input.is_key_just_pressed(KeyCode::Enter) {
                        submitted = true;
                    }
                }
                new_value = ti.value.clone();
            }

            if blurred {
                apply_focus_change(world, &mut focus, None, &mut events);
            }
            if text_changed {
                events.push(UiEvent::TextChanged {
                    id: entity_ui_id(world, ti_entity),
                    entity: ti_entity,
                    text: new_value.clone(),
                });
            }
            if submitted {
                events.push(UiEvent::Submitted {
                    id: entity_ui_id(world, ti_entity),
                    entity: ti_entity,
                    text: new_value,
                });
            }
        } else {
            let mut esc_consumed = false;
            if let Some(fe) = focus.focused_entity
                && !is_widget_disabled(world, fe)
            {
                if input.is_key_just_pressed(KeyCode::Enter)
                    || input.is_key_just_pressed(KeyCode::Space)
                {
                    keyboard_captured = true;
                    if world.get::<UiDropdown>(fe).is_some() {
                        if let Some(mut dd) = world.get_mut::<UiDropdown>(fe) {
                            dd.open = !dd.open;
                            dd.hovered_option = None;
                        }
                    } else {
                        activate_clickable_widget(world, fe, &mut events);
                    }
                } else if world.get::<UiSlider>(fe).is_some() {
                    let dir = if input.is_key_just_pressed(KeyCode::ArrowRight)
                        || input.is_key_just_pressed(KeyCode::ArrowUp)
                    {
                        1.0
                    } else if input.is_key_just_pressed(KeyCode::ArrowLeft)
                        || input.is_key_just_pressed(KeyCode::ArrowDown)
                    {
                        -1.0
                    } else {
                        0.0
                    };
                    if dir != 0.0 {
                        keyboard_captured = true;
                        let mut changed = None;
                        if let Some(mut s) = world.get_mut::<UiSlider>(fe) {
                            let delta = if s.step > 0.0 {
                                s.step * dir
                            } else {
                                (s.max - s.min) * 0.05 * dir
                            };
                            let next = s.clamp_and_snap(s.value + delta);
                            if (next - s.value).abs() > 1e-6 {
                                s.value = next;
                                changed = Some(next);
                            }
                        }
                        if let Some(val) = changed {
                            events.push(UiEvent::ValueChanged {
                                id: entity_ui_id(world, fe),
                                entity: fe,
                                value: val,
                            });
                        }
                    }
                } else if input.is_key_just_pressed(KeyCode::Escape) && stack.active_modal.is_none()
                {
                    keyboard_captured = true;
                    esc_consumed = true;
                    apply_focus_change(world, &mut focus, None, &mut events);
                }
            }

            if !esc_consumed
                && input.is_key_just_pressed(KeyCode::Escape)
                && let Some(modal_entity) = stack.active_modal
            {
                let mut closed = false;
                if let Some(mut modal) = world.get_mut::<UiModal>(modal_entity)
                    && modal.open
                    && modal.close_on_escape
                {
                    modal.open = false;
                    closed = true;
                }
                if closed {
                    keyboard_captured = true;
                    apply_focus_change(world, &mut focus, None, &mut events);
                    events.push(UiEvent::ModalClosed {
                        id: entity_ui_id(world, modal_entity),
                        entity: modal_entity,
                    });
                }
            }
        }
    }

    world.insert_resource(focus);
    if let Some(mut input_mut) = world.get_resource_mut::<InputState>() {
        input_mut.pointer_captured_by_ui = mouse_captured;
        input_mut.keyboard_captured_by_ui = keyboard_captured;
        for touch in &mut input_mut.touches {
            if let Some(&cap) = touch_captures.get(&touch.id) {
                touch.captured_by_ui = cap;
            }
        }
        for touch in &mut input_mut.ended_touches {
            if let Some(&cap) = touch_captures.get(&touch.id) {
                touch.captured_by_ui = cap;
            }
        }
    }
    if let Some(mut queue) = world.get_resource_mut::<UiEventQueue>() {
        queue.events = events.clone();
    }
    events
}

fn sanitize_focus(
    world: &mut EcsWorld,
    stack: &UiStack,
    focus: &mut UiFocus,
    events: &mut Vec<UiEvent>,
) {
    let min_index = stack.active_modal_start_index.unwrap_or(0);
    let in_active_layer = |e: Entity| stack.entities[min_index..].contains(&e);

    if let Some(e) = focus.focused_entity {
        let valid = world.entities().contains(e)
            && world.get::<UiComputedNode>(e).is_some_and(|c| c.visible)
            && !stack.hit_test_ignored.contains(&e)
            && !is_widget_disabled(world, e)
            && in_active_layer(e)
            && (focus.focused_text_input != Some(e)
                || world.get::<UiTextInput>(e).is_some_and(|ti| ti.focused));
        if !valid {
            apply_focus_change(world, focus, None, events);
        }
    } else if let Some(e) = focus.focused_text_input {
        let valid = world.entities().contains(e)
            && world.get::<UiComputedNode>(e).is_some_and(|c| c.visible)
            && world
                .get::<UiTextInput>(e)
                .is_some_and(|ti| ti.focused && !ti.disabled)
            && in_active_layer(e);
        if valid {
            focus.focused_entity = Some(e);
        } else {
            if let Some(mut ti) = world.get_mut::<UiTextInput>(e) {
                ti.focused = false;
            }
            focus.focused_text_input = None;
        }
    }

    if let Some(e) = focus.hovered_entity
        && (!world.entities().contains(e)
            || !world.get::<UiComputedNode>(e).is_some_and(|c| c.visible)
            || stack.hit_test_ignored.contains(&e))
    {
        focus.hovered_entity = None;
    }

    let stale_ptrs: Vec<PointerId> = focus
        .pointer_captures
        .iter()
        .filter_map(|(&ptr, cap)| {
            let valid = world.entities().contains(cap.entity)
                && world
                    .get::<UiComputedNode>(cap.entity)
                    .is_some_and(|c| c.visible)
                && match cap.kind {
                    PointerCaptureKind::Slider => world
                        .get::<UiSlider>(cap.entity)
                        .is_some_and(|s| !s.disabled),
                    PointerCaptureKind::Scrollbar | PointerCaptureKind::TouchScroll { .. } => {
                        world.get::<UiScrollView>(cap.entity).is_some()
                    }
                    _ => true,
                };
            (!valid).then_some(ptr)
        })
        .collect();
    for ptr in stale_ptrs {
        release_pointer_capture(world, focus, ptr);
    }

    sync_legacy_focus_fields(focus);
}

fn sync_legacy_focus_fields(focus: &mut UiFocus) {
    let pick = |pred: fn(&PointerCaptureKind) -> bool| -> Option<Entity> {
        if let Some(cap) = focus.pointer_captures.get(&PointerId::Mouse)
            && pred(&cap.kind)
        {
            return Some(cap.entity);
        }
        focus
            .pointer_captures
            .values()
            .find(|cap| pred(&cap.kind))
            .map(|cap| cap.entity)
    };
    focus.pressed_entity = pick(|k| matches!(k, PointerCaptureKind::Pressed));
    focus.active_slider = pick(|k| matches!(k, PointerCaptureKind::Slider));
    focus.active_scroll = pick(|k| matches!(k, PointerCaptureKind::Scrollbar));
}

fn release_pointer_capture(world: &mut EcsWorld, focus: &mut UiFocus, pointer: PointerId) {
    let Some(cap) = focus.pointer_captures.remove(&pointer) else {
        return;
    };
    match cap.kind {
        PointerCaptureKind::Slider => {
            let still_held = focus.pointer_captures.values().any(|other| {
                other.entity == cap.entity && matches!(other.kind, PointerCaptureKind::Slider)
            });
            if !still_held && let Some(mut s) = world.get_mut::<UiSlider>(cap.entity) {
                s.dragging = false;
            }
        }
        PointerCaptureKind::Scrollbar => {
            let still_held = focus.pointer_captures.values().any(|other| {
                other.entity == cap.entity && matches!(other.kind, PointerCaptureKind::Scrollbar)
            });
            if !still_held && let Some(mut sv) = world.get_mut::<UiScrollView>(cap.entity) {
                sv.dragging_axis = None;
            }
        }
        _ => {}
    }
}

fn apply_focus_change(
    world: &mut EcsWorld,
    focus: &mut UiFocus,
    next: Option<Entity>,
    events: &mut Vec<UiEvent>,
) {
    if focus.focused_entity == next {
        if let Some(e) = next
            && world.get::<UiTextInput>(e).is_some()
        {
            focus.focused_text_input = Some(e);
            if let Some(mut ti) = world.get_mut::<UiTextInput>(e) {
                ti.focused = true;
            }
        }
        return;
    }

    if let Some(prev) = focus.focused_entity.take() {
        if focus.focused_text_input == Some(prev) {
            focus.focused_text_input = None;
        }
        if let Some(mut ti) = world.get_mut::<UiTextInput>(prev) {
            ti.focused = false;
            ti.selection_anchor = None;
        }
        if world.entities().contains(prev) {
            events.push(UiEvent::FocusLost {
                id: entity_ui_id(world, prev),
                entity: prev,
            });
        }
    } else if let Some(prev_ti) = focus.focused_text_input.take() {
        if let Some(mut ti) = world.get_mut::<UiTextInput>(prev_ti) {
            ti.focused = false;
            ti.selection_anchor = None;
        }
        if world.entities().contains(prev_ti) {
            events.push(UiEvent::FocusLost {
                id: entity_ui_id(world, prev_ti),
                entity: prev_ti,
            });
        }
    }

    focus.focused_entity = next;
    if let Some(entity) = next {
        if let Some(mut ti) = world.get_mut::<UiTextInput>(entity) {
            ti.focused = true;
            ti.caret = ti.char_len();
            ti.selection_anchor = None;
            ti.caret_blink = 0.0;
            focus.focused_text_input = Some(entity);
        }
        events.push(UiEvent::FocusGained {
            id: entity_ui_id(world, entity),
            entity,
        });
    }
}

fn process_open_dropdowns(
    world: &mut EcsWorld,
    stack: &UiStack,
    px: f32,
    py: f32,
    pressed: bool,
    update_hover: bool,
    events: &mut Vec<UiEvent>,
) -> (bool, bool) {
    let mut hit_any = false;
    let mut consumed = false;
    for &dd_entity in stack.open_dropdowns.iter().rev() {
        if stack.hit_test_ignored.contains(&dd_entity) {
            continue;
        }
        let Some(comp) = world.get::<UiComputedNode>(dd_entity).copied() else {
            continue;
        };
        let Some(dd_snapshot) = world.get::<UiDropdown>(dd_entity).cloned() else {
            continue;
        };
        if !dd_snapshot.open || dd_snapshot.disabled {
            continue;
        }
        let menu_rect = dd_snapshot.menu_rect(&comp);
        if rect_contains(menu_rect, px, py) {
            hit_any = true;
            let rel_y = (py - menu_rect[1]).max(0.0);
            let idx = ((rel_y / dd_snapshot.item_height()) as usize)
                .min(dd_snapshot.options.len().saturating_sub(1));
            if update_hover && let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity) {
                dd.hovered_option = Some(idx);
            }
            if pressed && !dd_snapshot.options.is_empty() {
                let changed = dd_snapshot.selected != idx;
                let value = dd_snapshot.options[idx].clone();
                if let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity) {
                    dd.selected = idx;
                    dd.open = false;
                    dd.hovered_option = None;
                }
                if changed {
                    events.push(UiEvent::SelectionChanged {
                        id: entity_ui_id(world, dd_entity),
                        entity: dd_entity,
                        index: idx,
                        value,
                    });
                }
                consumed = true;
                break;
            }
        } else {
            if update_hover && let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity) {
                dd.hovered_option = None;
            }
            if pressed
                && !comp.clipped_contains(px, py)
                && let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity)
            {
                dd.open = false;
            }
        }
    }
    (hit_any, consumed)
}

fn hit_test_point(world: &EcsWorld, stack: &UiStack, px: f32, py: f32) -> HitResult {
    let min_index = stack.active_modal_start_index.unwrap_or(0);
    let mut target = None;

    for &entity in stack.entities[min_index..].iter().rev() {
        if stack.hit_test_ignored.contains(&entity) {
            continue;
        }
        let Some(comp) = world.get::<UiComputedNode>(entity).copied() else {
            continue;
        };
        if !comp.clipped_contains(px, py) {
            continue;
        }
        let mode = world
            .get::<UiHitTest>(entity)
            .map_or(UiHitTestMode::Auto, |h| h.0);
        let blocks = match mode {
            UiHitTestMode::Ignore | UiHitTestMode::PassThrough => false,
            UiHitTestMode::Block => true,
            UiHitTestMode::Auto => is_auto_blocking(world, entity),
        };
        if blocks {
            target = Some(entity);
            break;
        }
    }

    let scroll_view = target.and_then(|t| find_ancestor_scroll_view(world, stack, t, px, py));
    let captured = target.is_some() || stack.active_modal.is_some();
    HitResult {
        target,
        scroll_view,
        captured,
    }
}

fn find_ancestor_scroll_view(
    world: &EcsWorld,
    stack: &UiStack,
    start: Entity,
    px: f32,
    py: f32,
) -> Option<Entity> {
    let min_index = stack.active_modal_start_index.unwrap_or(0);
    let mut cursor = Some(start);
    while let Some(e) = cursor {
        if stack.hit_test_ignored.contains(&e) {
            return None;
        }
        if world.get::<UiScrollView>(e).is_some()
            && world
                .get::<UiComputedNode>(e)
                .is_some_and(|c| c.visible && c.clipped_contains(px, py))
            && (min_index == 0 || stack.entities[min_index..].contains(&e))
        {
            return Some(e);
        }
        if Some(e) == stack.active_modal {
            break;
        }
        cursor = world.get::<ChildOf>(e).map(|p| p.parent());
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn handle_pointer_down(
    world: &mut EcsWorld,
    stack: &UiStack,
    focus: &mut UiFocus,
    pointer: PointerId,
    button: Option<MouseButton>,
    pos: [f32; 2],
    is_touch: bool,
    events: &mut Vec<UiEvent>,
) -> bool {
    let [px, py] = pos;
    let hit = hit_test_point(world, stack, px, py);

    // Blur focused widget if pressing outside it.
    if focus.focused_entity.is_some() && focus.focused_entity != hit.target {
        apply_focus_change(world, focus, None, events);
    }

    // Check modal backdrop click when clicking outside the modal's inner children.
    if let Some(modal_entity) = stack.active_modal
        && (hit.target.is_none() || hit.target == Some(modal_entity))
    {
        let mut closed = false;
        if let Some(mut modal) = world.get_mut::<UiModal>(modal_entity)
            && modal.open
            && modal.close_on_backdrop
        {
            modal.open = false;
            closed = true;
        }
        if closed {
            apply_focus_change(world, focus, None, events);
            events.push(UiEvent::ModalClosed {
                id: entity_ui_id(world, modal_entity),
                entity: modal_entity,
            });
        }
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: modal_entity,
                kind: PointerCaptureKind::Backdrop,
            },
        );
        return true;
    }

    // Check scrollbar thumb / track hit on hovered ScrollView first.
    if let Some(scroll_entity) = hit.scroll_view
        && let Some(axis) = hit_test_scrollbar(world, scroll_entity, px, py)
    {
        let cur = world
            .get::<UiScrollPosition>(scroll_entity)
            .copied()
            .unwrap_or_default();
        if let Some(mut sv) = world.get_mut::<UiScrollView>(scroll_entity) {
            sv.dragging_axis = Some(axis);
            sv.drag_start_pointer = [px, py];
            sv.drag_start_scroll = [cur.x, cur.y];
        }
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: scroll_entity,
                kind: PointerCaptureKind::Scrollbar,
            },
        );
        events.push(UiEvent::PointerDown {
            id: entity_ui_id(world, scroll_entity),
            entity: scroll_entity,
            pointer,
            button,
            pos,
        });
        return true;
    }

    let Some(target) = hit.target else {
        return hit.captured;
    };

    if is_widget_disabled(world, target) {
        return true;
    }

    events.push(UiEvent::PointerDown {
        id: entity_ui_id(world, target),
        entity: target,
        pointer,
        button,
        pos,
    });

    if world.get::<UiSlider>(target).is_some() {
        if let Some(mut s) = world.get_mut::<UiSlider>(target) {
            s.dragging = true;
        }
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: target,
                kind: PointerCaptureKind::Slider,
            },
        );
        if update_slider_from_pointer(world, target, px, py)
            && let Some(val) = world.get::<UiSlider>(target).map(|s| s.value)
        {
            events.push(UiEvent::ValueChanged {
                id: entity_ui_id(world, target),
                entity: target,
                value: val,
            });
        }
    } else if world.get::<UiTextInput>(target).is_some() {
        apply_focus_change(world, focus, Some(target), events);
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: target,
                kind: PointerCaptureKind::Opaque,
            },
        );
    } else if world.get::<UiDropdown>(target).is_some() {
        for &other in &stack.open_dropdowns {
            if other != target
                && let Some(mut dd) = world.get_mut::<UiDropdown>(other)
            {
                dd.open = false;
                dd.hovered_option = None;
            }
        }
        if let Some(mut dd) = world.get_mut::<UiDropdown>(target) {
            dd.open = !dd.open;
            dd.hovered_option = None;
        }
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: target,
                kind: PointerCaptureKind::Opaque,
            },
        );
    } else if is_clickable_widget(world, target) {
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: target,
                kind: PointerCaptureKind::Pressed,
            },
        );
    } else if is_touch && let Some(scroll_entity) = hit.scroll_view {
        let cur = world
            .get::<UiScrollPosition>(scroll_entity)
            .copied()
            .unwrap_or_default();
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: scroll_entity,
                kind: PointerCaptureKind::TouchScroll {
                    start_pointer: pos,
                    start_scroll: [cur.x, cur.y],
                    dragging: false,
                },
            },
        );
    } else {
        focus.pointer_captures.insert(
            pointer,
            PointerCapture {
                entity: target,
                kind: PointerCaptureKind::Opaque,
            },
        );
    }

    true
}

fn handle_pointer_move_active(
    world: &mut EcsWorld,
    stack: &UiStack,
    focus: &mut UiFocus,
    pointer: PointerId,
    start_pos: [f32; 2],
    pos: [f32; 2],
    events: &mut Vec<UiEvent>,
) -> bool {
    let Some(cap) = focus.pointer_captures.get(&pointer).copied() else {
        return false;
    };
    let [px, py] = pos;
    match cap.kind {
        PointerCaptureKind::Slider => {
            if update_slider_from_pointer(world, cap.entity, px, py)
                && let Some(val) = world.get::<UiSlider>(cap.entity).map(|s| s.value)
            {
                events.push(UiEvent::ValueChanged {
                    id: entity_ui_id(world, cap.entity),
                    entity: cap.entity,
                    value: val,
                });
            }
            true
        }
        PointerCaptureKind::Scrollbar => {
            update_scroll_drag(world, cap.entity, px, py);
            true
        }
        PointerCaptureKind::TouchScroll {
            start_pointer,
            start_scroll,
            dragging,
        } => {
            let dx = px - start_pointer[0];
            let dy = py - start_pointer[1];
            if dragging || dx.hypot(dy) >= TOUCH_SCROLL_SLOP_PX {
                if let Some(sv) = world.get::<UiScrollView>(cap.entity).copied()
                    && let Some(mut sp) = world.get_mut::<UiScrollPosition>(cap.entity)
                {
                    if sv.scroll_x {
                        sp.x = (start_scroll[0] - dx).clamp(0.0, sp.max_x);
                    }
                    if sv.scroll_y {
                        sp.y = (start_scroll[1] - dy).clamp(0.0, sp.max_y);
                    }
                }
                if let Some(entry) = focus.pointer_captures.get_mut(&pointer) {
                    entry.kind = PointerCaptureKind::TouchScroll {
                        start_pointer,
                        start_scroll,
                        dragging: true,
                    };
                }
            }
            true
        }
        PointerCaptureKind::Pressed => {
            if matches!(pointer, PointerId::Touch { .. })
                && (px - start_pos[0]).hypot(py - start_pos[1]) >= TOUCH_PROMOTE_SCROLL_SLOP_PX
                && let Some(scroll_entity) =
                    find_ancestor_scroll_view(world, stack, cap.entity, start_pos[0], start_pos[1])
            {
                let cur = world
                    .get::<UiScrollPosition>(scroll_entity)
                    .copied()
                    .unwrap_or_default();
                let dx = px - start_pos[0];
                let dy = py - start_pos[1];
                if let Some(sv) = world.get::<UiScrollView>(scroll_entity).copied()
                    && let Some(mut sp) = world.get_mut::<UiScrollPosition>(scroll_entity)
                {
                    if sv.scroll_x {
                        sp.x = (cur.x - dx).clamp(0.0, sp.max_x);
                    }
                    if sv.scroll_y {
                        sp.y = (cur.y - dy).clamp(0.0, sp.max_y);
                    }
                }
                focus.pointer_captures.insert(
                    pointer,
                    PointerCapture {
                        entity: scroll_entity,
                        kind: PointerCaptureKind::TouchScroll {
                            start_pointer: start_pos,
                            start_scroll: [cur.x, cur.y],
                            dragging: true,
                        },
                    },
                );
            }
            true
        }
        PointerCaptureKind::Backdrop | PointerCaptureKind::Opaque => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_pointer_up(
    world: &mut EcsWorld,
    stack: &UiStack,
    focus: &mut UiFocus,
    pointer: PointerId,
    button: Option<MouseButton>,
    pos: [f32; 2],
    cancelled: bool,
    in_viewport: bool,
    events: &mut Vec<UiEvent>,
) -> bool {
    let capture = focus.pointer_captures.remove(&pointer);
    let mut captured = capture.is_some();

    if cancelled {
        if let Some(cap) = capture {
            finish_capture_drag_flags(world, focus, cap);
        }
        return captured;
    }

    let [px, py] = pos;
    let hit = if in_viewport {
        hit_test_point(world, stack, px, py)
    } else {
        HitResult::default()
    };
    if pointer == PointerId::Mouse && hit.captured {
        captured = true;
    }

    if let Some(cap) = capture {
        if !matches!(cap.kind, PointerCaptureKind::Backdrop)
            && world.entities().contains(cap.entity)
            && !is_widget_disabled(world, cap.entity)
        {
            events.push(UiEvent::PointerUp {
                id: entity_ui_id(world, cap.entity),
                entity: cap.entity,
                pointer,
                button,
                pos,
            });
        }
        if matches!(cap.kind, PointerCaptureKind::Pressed)
            && in_viewport
            && hit.target == Some(cap.entity)
            && !is_widget_disabled(world, cap.entity)
        {
            activate_clickable_widget(world, cap.entity, events);
        }
        finish_capture_drag_flags(world, focus, cap);
    } else if pointer == PointerId::Mouse
        && let Some(target) = hit.target
        && !is_widget_disabled(world, target)
    {
        events.push(UiEvent::PointerUp {
            id: entity_ui_id(world, target),
            entity: target,
            pointer,
            button,
            pos,
        });
    }

    captured
}

fn finish_capture_drag_flags(world: &mut EcsWorld, focus: &UiFocus, cap: PointerCapture) {
    match cap.kind {
        PointerCaptureKind::Slider => {
            let still_held = focus.pointer_captures.values().any(|other| {
                other.entity == cap.entity && matches!(other.kind, PointerCaptureKind::Slider)
            });
            if !still_held && let Some(mut s) = world.get_mut::<UiSlider>(cap.entity) {
                s.dragging = false;
            }
        }
        PointerCaptureKind::Scrollbar => {
            let still_held = focus.pointer_captures.values().any(|other| {
                other.entity == cap.entity && matches!(other.kind, PointerCaptureKind::Scrollbar)
            });
            if !still_held && let Some(mut sv) = world.get_mut::<UiScrollView>(cap.entity) {
                sv.dragging_axis = None;
            }
        }
        _ => {}
    }
}

fn activate_clickable_widget(world: &mut EcsWorld, entity: Entity, events: &mut Vec<UiEvent>) {
    if world.get::<UiButton>(entity).is_some() {
        events.push(UiEvent::Click {
            id: entity_ui_id(world, entity),
            entity,
        });
    } else if let Some(mut cb) = world.get_mut::<UiCheckbox>(entity) {
        cb.checked = !cb.checked;
        let checked = cb.checked;
        events.push(UiEvent::Toggled {
            id: entity_ui_id(world, entity),
            entity,
            checked,
        });
    } else if let Some(mut tg) = world.get_mut::<UiToggle>(entity) {
        tg.checked = !tg.checked;
        let checked = tg.checked;
        events.push(UiEvent::Toggled {
            id: entity_ui_id(world, entity),
            entity,
            checked,
        });
    } else if let Some(rb) = world.get::<UiRadioButton>(entity).cloned()
        && let Some((group_entity, group_id, idx, changed)) =
            select_radio_option(world, entity, &rb.group, &rb.value)
        && changed
    {
        events.push(UiEvent::SelectionChanged {
            id: group_id,
            entity: group_entity,
            index: idx,
            value: rb.value,
        });
    }
}

fn entity_ui_id(world: &EcsWorld, entity: Entity) -> String {
    world
        .get::<UiId>(entity)
        .map(|id| id.0.clone())
        .unwrap_or_default()
}

fn rect_contains(rect: [f32; 4], px: f32, py: f32) -> bool {
    rect[2] > 0.0
        && rect[3] > 0.0
        && px >= rect[0]
        && py >= rect[1]
        && px <= rect[0] + rect[2]
        && py <= rect[1] + rect[3]
}

fn is_auto_blocking(world: &EcsWorld, entity: Entity) -> bool {
    is_interactive_widget(world, entity)
        || world.get::<UiScrollView>(entity).is_some()
        || world.get::<UiModal>(entity).is_some_and(|m| m.open)
        || world
            .get::<UiBackgroundColor>(entity)
            .is_some_and(|bg| bg.0[3] > 0.001)
}

fn is_focusable_widget(world: &EcsWorld, stack: &UiStack, entity: Entity) -> bool {
    if stack.hit_test_ignored.contains(&entity) {
        return false;
    }
    let mode = world
        .get::<UiHitTest>(entity)
        .map_or(UiHitTestMode::Auto, |h| h.0);
    if matches!(mode, UiHitTestMode::Ignore | UiHitTestMode::PassThrough) {
        return false;
    }
    is_interactive_widget(world, entity) && !is_widget_disabled(world, entity)
}

fn is_interactive_widget(world: &EcsWorld, entity: Entity) -> bool {
    world.get::<UiButton>(entity).is_some()
        || world.get::<UiSlider>(entity).is_some()
        || world.get::<UiCheckbox>(entity).is_some()
        || world.get::<UiToggle>(entity).is_some()
        || world.get::<UiRadioButton>(entity).is_some()
        || world.get::<UiTextInput>(entity).is_some()
        || world.get::<UiDropdown>(entity).is_some()
}

fn is_clickable_widget(world: &EcsWorld, entity: Entity) -> bool {
    world.get::<UiButton>(entity).is_some()
        || world.get::<UiCheckbox>(entity).is_some()
        || world.get::<UiToggle>(entity).is_some()
        || world.get::<UiRadioButton>(entity).is_some()
}

fn is_widget_disabled(world: &EcsWorld, entity: Entity) -> bool {
    world.get::<UiButton>(entity).is_some_and(|w| w.disabled)
        || world.get::<UiSlider>(entity).is_some_and(|w| w.disabled)
        || world.get::<UiCheckbox>(entity).is_some_and(|w| w.disabled)
        || world.get::<UiToggle>(entity).is_some_and(|w| w.disabled)
        || world
            .get::<UiRadioButton>(entity)
            .is_some_and(|w| w.disabled)
        || world.get::<UiTextInput>(entity).is_some_and(|w| w.disabled)
        || world.get::<UiDropdown>(entity).is_some_and(|w| w.disabled)
}

fn update_slider_from_pointer(world: &mut EcsWorld, entity: Entity, px: f32, py: f32) -> bool {
    let Some(comp) = world.get::<UiComputedNode>(entity).copied() else {
        return false;
    };
    let Some(mut slider) = world.get_mut::<UiSlider>(entity) else {
        return false;
    };
    let t = if slider.vertical {
        if comp.height <= f32::EPSILON {
            0.0
        } else {
            1.0 - ((py - comp.y) / comp.height).clamp(0.0, 1.0)
        }
    } else if comp.width <= f32::EPSILON {
        0.0
    } else {
        ((px - comp.x) / comp.width).clamp(0.0, 1.0)
    };
    let raw = slider.min + t * (slider.max - slider.min);
    let next = slider.clamp_and_snap(raw);
    if (next - slider.value).abs() > 1e-6 {
        slider.value = next;
        true
    } else {
        false
    }
}

fn hit_test_scrollbar(
    world: &EcsWorld,
    entity: Entity,
    px: f32,
    py: f32,
) -> Option<ScrollDragAxis> {
    let comp = world.get::<UiComputedNode>(entity).copied()?;
    let sv = world.get::<UiScrollView>(entity).copied()?;
    let sp = world.get::<UiScrollPosition>(entity).copied()?;
    if !sv.show_scrollbar {
        return None;
    }
    if sv.scroll_y && sp.max_y > 0.0 && comp.width > SCROLLBAR_HIT_THICKNESS {
        let track = [
            comp.x + comp.width - SCROLLBAR_HIT_THICKNESS,
            comp.y,
            SCROLLBAR_HIT_THICKNESS,
            comp.height,
        ];
        if rect_contains(track, px, py) {
            return Some(ScrollDragAxis::Vertical);
        }
    }
    if sv.scroll_x && sp.max_x > 0.0 && comp.height > SCROLLBAR_HIT_THICKNESS {
        let track = [
            comp.x,
            comp.y + comp.height - SCROLLBAR_HIT_THICKNESS,
            comp.width,
            SCROLLBAR_HIT_THICKNESS,
        ];
        if rect_contains(track, px, py) {
            return Some(ScrollDragAxis::Horizontal);
        }
    }
    None
}

fn update_scroll_drag(world: &mut EcsWorld, entity: Entity, px: f32, py: f32) {
    let Some(comp) = world.get::<UiComputedNode>(entity).copied() else {
        return;
    };
    let Some(sv) = world.get::<UiScrollView>(entity).copied() else {
        return;
    };
    let Some(axis) = sv.dragging_axis else {
        return;
    };
    let Some(mut sp) = world.get_mut::<UiScrollPosition>(entity) else {
        return;
    };
    match axis {
        ScrollDragAxis::Vertical => {
            if sp.max_y > 0.0 && comp.height > 1.0 {
                let thumb_h = (comp.height * (comp.height / comp.content_height.max(comp.height)))
                    .clamp(18.0, comp.height);
                let travel = (comp.height - thumb_h).max(1.0);
                let dy = py - sv.drag_start_pointer[1];
                let ratio = dy / travel;
                sp.y = (sv.drag_start_scroll[1] + ratio * sp.max_y).clamp(0.0, sp.max_y);
            }
        }
        ScrollDragAxis::Horizontal => {
            if sp.max_x > 0.0 && comp.width > 1.0 {
                let thumb_w = (comp.width * (comp.width / comp.content_width.max(comp.width)))
                    .clamp(18.0, comp.width);
                let travel = (comp.width - thumb_w).max(1.0);
                let dx = px - sv.drag_start_pointer[0];
                let ratio = dx / travel;
                sp.x = (sv.drag_start_scroll[0] + ratio * sp.max_x).clamp(0.0, sp.max_x);
            }
        }
    }
}

fn select_radio_option(
    world: &mut EcsWorld,
    button_entity: Entity,
    group_name: &str,
    value: &str,
) -> Option<(Entity, String, usize, bool)> {
    // 1. Resolve RadioGroup entity by `UiId(group_name)` first, else walk ancestors.
    let page = world.get::<super::UiInstance>(button_entity).map(|i| i.0);
    let mut group_entity = world
        .get_resource::<UiIdIndex>()
        .and_then(|idx| idx.lookup(page, group_name))
        .filter(|&e| world.get::<UiRadioGroup>(e).is_some());

    if group_entity.is_none() {
        let mut cursor = world.get::<ChildOf>(button_entity).map(|p| p.parent());
        while let Some(anc) = cursor {
            if world.get::<UiRadioGroup>(anc).is_some() {
                group_entity = Some(anc);
                break;
            }
            cursor = world.get::<ChildOf>(anc).map(|p| p.parent());
        }
    }
    let group_entity = group_entity?;

    // Compute deterministic index of this option among all buttons in the same group.
    let mut group_values: Vec<String> = Vec::new();
    {
        let mut q = world.query::<(&UiRadioButton, Option<&super::UiInstance>)>();
        for (rb, inst) in q.iter(world) {
            if inst.map(|i| i.0) == page && rb.group == group_name {
                group_values.push(rb.value.clone());
            }
        }
    }
    let idx = group_values.iter().position(|v| v == value).unwrap_or(0);

    let group_id = entity_ui_id(world, group_entity);
    let mut group = world.get_mut::<UiRadioGroup>(group_entity)?;
    let changed = group.selected != value;
    group.selected = value.to_owned();
    Some((group_entity, group_id, idx, changed))
}

fn move_caret(ti: &mut UiTextInput, delta: isize, extend_selection: bool) {
    let len = ti.char_len();
    let target = if !extend_selection && let Some((lo, hi)) = ti.selection_range() {
        ti.selection_anchor = None;
        if delta < 0 { lo } else { hi }
    } else {
        (ti.caret as isize + delta).clamp(0, len as isize) as usize
    };
    move_caret_to(ti, target, extend_selection);
}

fn move_caret_to(ti: &mut UiTextInput, target: usize, extend_selection: bool) {
    let target = target.min(ti.char_len());
    if extend_selection {
        if ti.selection_anchor.is_none() {
            ti.selection_anchor = Some(ti.caret);
        }
    } else {
        ti.selection_anchor = None;
    }
    ti.caret = target;
    ti.caret_blink = 0.0;
    if ti.selection_anchor == Some(ti.caret) {
        ti.selection_anchor = None;
    }
}

fn delete_selection(ti: &mut UiTextInput) -> bool {
    let Some((lo, hi)) = ti.selection_range() else {
        return false;
    };
    let start = ti.byte_offset_for_char(lo);
    let end = ti.byte_offset_for_char(hi);
    ti.value.replace_range(start..end, "");
    ti.caret = lo;
    ti.selection_anchor = None;
    ti.caret_blink = 0.0;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        UiFlexDirection, UiLayoutAsset, UiNodeDef, UiOverflowAxis, UiPositionType, UiVal,
        UiWidgetDef,
    };
    use crate::fileloader::uid::AssetUid;
    use crate::input::InputEvent;
    use crate::ui::{mount_ui_layout, update_ui_layout};

    fn run_frame(world: &mut EcsWorld, events: &[InputEvent]) -> Vec<UiEvent> {
        {
            let mut input = world.resource_mut::<InputState>();
            input.begin_frame();
            for ev in events {
                input.apply_event(ev.clone());
            }
        }
        update_ui_layout(world, None, [800.0, 600.0], 1.0);
        let ui_events = process_ui_interaction(world, 1.0 / 60.0);
        update_ui_layout(world, None, [800.0, 600.0], 1.0);
        ui_events
    }

    fn center_of(world: &EcsWorld, id: &str) -> (f32, f32) {
        let e = world.resource::<UiIdIndex>().get(id).unwrap();
        let c = world.get::<UiComputedNode>(e).unwrap();
        (c.x + c.width * 0.5, c.y + c.height * 0.5)
    }

    #[test]
    fn mainstream_widgets_hit_testing_state_machines_and_input_capture() {
        let mut world = EcsWorld::new();
        world.insert_resource(InputState::default());
        let page = AssetUid::deterministic("test", "/assets/ui/widgets");

        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);
        root.style.flex_direction = UiFlexDirection::Column;
        root.style.row_gap = 8.0;

        let mut btn = UiNodeDef {
            id: "btn".into(),
            parent: Some("root".into()),
            background: Some([0.2, 0.4, 0.8, 1.0]),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: Some([0.3, 0.5, 0.9, 1.0]),
                pressed_color: Some([0.1, 0.2, 0.5, 1.0]),
                disabled_color: None,
            }),
            ..Default::default()
        };
        btn.style.width = UiVal::Px(120.0);
        btn.style.height = UiVal::Px(32.0);

        let mut btn_disabled = UiNodeDef {
            id: "btn_disabled".into(),
            parent: Some("root".into()),
            background: Some([0.3, 0.3, 0.3, 1.0]),
            widget: Some(UiWidgetDef::Button {
                disabled: true,
                hover_color: None,
                pressed_color: None,
                disabled_color: Some([0.2, 0.2, 0.2, 1.0]),
            }),
            ..Default::default()
        };
        btn_disabled.style.width = UiVal::Px(120.0);
        btn_disabled.style.height = UiVal::Px(32.0);

        let mut slider = UiNodeDef {
            id: "slider".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Slider {
                min: 0.0,
                max: 100.0,
                value: 20.0,
                step: 10.0,
                vertical: false,
                fill_color: [0.2, 0.6, 1.0, 1.0],
                thumb_color: [1.0; 4],
                disabled: false,
            }),
            ..Default::default()
        };
        slider.style.width = UiVal::Px(200.0);
        slider.style.height = UiVal::Px(24.0);

        let mut checkbox = UiNodeDef {
            id: "cb".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Checkbox {
                checked: false,
                check_color: [0.2, 0.8, 0.4, 1.0],
                disabled: false,
            }),
            ..Default::default()
        };
        checkbox.style.width = UiVal::Px(24.0);
        checkbox.style.height = UiVal::Px(24.0);

        let mut toggle = UiNodeDef {
            id: "tg".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Toggle {
                checked: false,
                on_color: [0.2, 0.8, 0.4, 1.0],
                off_color: [0.3, 0.3, 0.3, 1.0],
                knob_color: [1.0; 4],
                disabled: false,
            }),
            ..Default::default()
        };
        toggle.style.width = UiVal::Px(48.0);
        toggle.style.height = UiVal::Px(24.0);

        let mut radio_group = UiNodeDef {
            id: "diff_group".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::RadioGroup {
                selected: "easy".into(),
            }),
            ..Default::default()
        };
        radio_group.style.height = UiVal::Px(28.0);
        radio_group.style.column_gap = 12.0;

        let mut r1 = UiNodeDef {
            id: "r_easy".into(),
            parent: Some("diff_group".into()),
            widget: Some(UiWidgetDef::RadioButton {
                group: "diff_group".into(),
                value: "easy".into(),
                dot_color: [0.2, 0.6, 1.0, 1.0],
                disabled: false,
            }),
            ..Default::default()
        };
        r1.style.width = UiVal::Px(24.0);
        r1.style.height = UiVal::Px(24.0);

        let mut r2 = UiNodeDef {
            id: "r_hard".into(),
            parent: Some("diff_group".into()),
            widget: Some(UiWidgetDef::RadioButton {
                group: "diff_group".into(),
                value: "hard".into(),
                dot_color: [0.2, 0.6, 1.0, 1.0],
                disabled: false,
            }),
            ..Default::default()
        };
        r2.style.width = UiVal::Px(24.0);
        r2.style.height = UiVal::Px(24.0);

        let mut text_input = UiNodeDef {
            id: "name_input".into(),
            parent: Some("root".into()),
            background: Some([0.1, 0.1, 0.15, 1.0]),
            widget: Some(UiWidgetDef::TextInput {
                value: "Hi".into(),
                placeholder: "Name".into(),
                max_len: Some(12),
                disabled: false,
                text_color: [1.0; 4],
                placeholder_color: [0.5; 4],
                font_size: 16.0,
            }),
            ..Default::default()
        };
        text_input.style.width = UiVal::Px(180.0);
        text_input.style.height = UiVal::Px(32.0);

        let mut dropdown = UiNodeDef {
            id: "quality_dd".into(),
            parent: Some("root".into()),
            background: Some([0.15, 0.17, 0.22, 1.0]),
            widget: Some(UiWidgetDef::Dropdown {
                options: vec!["Low".into(), "Medium".into(), "High".into()],
                selected: 0,
                disabled: false,
                menu_bg: [0.1, 0.1, 0.14, 1.0],
                highlight_color: [0.2, 0.5, 0.9, 1.0],
                text_color: [1.0; 4],
                font_size: 16.0,
            }),
            ..Default::default()
        };
        dropdown.style.width = UiVal::Px(160.0);
        dropdown.style.height = UiVal::Px(30.0);

        let layout = UiLayoutAsset {
            name: "Widgets".into(),
            default_font: None,
            nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                root,
                btn,
                btn_disabled,
                slider,
                checkbox,
                toggle,
                radio_group,
                r1,
                r2,
                text_input,
                dropdown,
            ]),
        };
        mount_ui_layout(&mut world, page, &layout).unwrap();
        run_frame(&mut world, &[]);

        // Clicking empty transparent root area must NOT capture pointer.
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: 750.0,
                y: 550.0,
            }],
        );
        assert!(!world.resource::<InputState>().pointer_captured_by_ui);
        run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: 750.0,
                y: 550.0,
            }],
        );

        // Button hover -> press -> click, capturing pointer.
        let (bx, by) = center_of(&world, "btn");
        run_frame(&mut world, &[InputEvent::PointerMove { x: bx, y: by }]);
        let btn_e = world.resource::<UiIdIndex>().get("btn").unwrap();
        assert_eq!(
            *world.get::<UiInteraction>(btn_e).unwrap(),
            UiInteraction::Hovered
        );
        assert!(world.resource::<InputState>().pointer_captured_by_ui);

        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: bx,
                y: by,
            }],
        );
        assert_eq!(
            *world.get::<UiInteraction>(btn_e).unwrap(),
            UiInteraction::Pressed
        );

        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: bx,
                y: by,
            }],
        );
        assert!(evs.iter().any(|e| matches!(e, UiEvent::Click { id, .. } if id == "btn")));

        // Disabled button emits no Click.
        let (dbx, dby) = center_of(&world, "btn_disabled");
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: dbx,
                y: dby,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: dbx,
                y: dby,
            }],
        );
        assert!(evs.is_empty());

        // Slider click + continuous drag with step=10 snapping.
        let slider_e = world.resource::<UiIdIndex>().get("slider").unwrap();
        let sc = *world.get::<UiComputedNode>(slider_e).unwrap();
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: sc.x + sc.width * 0.52,
                y: sc.y + sc.height * 0.5,
            }],
        );
        assert!(evs.iter().any(
            |e| matches!(e, UiEvent::ValueChanged { id, value, .. } if id == "slider" && (*value - 50.0).abs() < 0.01)
        ));
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerMove {
                x: sc.x + sc.width * 0.91,
                y: sc.y + sc.height * 0.5,
            }],
        );
        assert!(
            matches!(evs.as_slice(), [UiEvent::ValueChanged { value, .. }] if (*value - 90.0).abs() < 0.01)
        );
        run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: sc.x + sc.width * 0.91,
                y: sc.y + sc.height * 0.5,
            }],
        );

        // Checkbox & Toggle flip.
        let (cbx, cby) = center_of(&world, "cb");
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: cbx,
                y: cby,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: cbx,
                y: cby,
            }],
        );
        assert!(evs.iter().any(
            |e| matches!(e, UiEvent::Toggled { id, checked: true, .. } if id == "cb")
        ));

        let (tgx, tgy) = center_of(&world, "tg");
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: tgx,
                y: tgy,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: tgx,
                y: tgy,
            }],
        );
        assert!(evs.iter().any(
            |e| matches!(e, UiEvent::Toggled { id, checked: true, .. } if id == "tg")
        ));

        // RadioGroup mutual exclusion.
        let (r2x, r2y) = center_of(&world, "r_hard");
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: r2x,
                y: r2y,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: r2x,
                y: r2y,
            }],
        );
        assert!(evs.iter().any(
            |e| matches!(e, UiEvent::SelectionChanged { id, value, .. } if id == "diff_group" && value == "hard")
        ));
        let grp_e = world.resource::<UiIdIndex>().get("diff_group").unwrap();
        assert_eq!(world.get::<UiRadioGroup>(grp_e).unwrap().selected, "hard");

        // TextInput focus, char insert, shift-selection, backspace, enter submit, Esc blur + keyboard capture.
        let (tx, ty) = center_of(&world, "name_input");
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: tx,
                y: ty,
            }],
        );
        run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: tx,
                y: ty,
            }],
        );
        assert!(world.resource::<InputState>().keyboard_captured_by_ui);

        let evs = run_frame(&mut world, &[InputEvent::TextInput { text: "!!".into() }]);
        assert!(matches!(evs.as_slice(), [UiEvent::TextChanged { text, .. }] if text == "Hi!!"));

        // Shift+ArrowLeft selects final '!', then Backspace removes it, Enter submits.
        let evs = run_frame(
            &mut world,
            &[
                InputEvent::KeyDown {
                    key: KeyCode::ShiftLeft,
                },
                InputEvent::KeyDown {
                    key: KeyCode::ArrowLeft,
                },
                InputEvent::KeyDown {
                    key: KeyCode::Backspace,
                },
                InputEvent::KeyDown {
                    key: KeyCode::Enter,
                },
            ],
        );
        assert!(
            evs.iter()
                .any(|e| matches!(e, UiEvent::Submitted { text, .. } if text == "Hi!"))
        );

        // Esc blurs TextInput and still captures keyboard for that frame.
        run_frame(
            &mut world,
            &[
                InputEvent::KeyUp {
                    key: KeyCode::ShiftLeft,
                },
                InputEvent::KeyDown {
                    key: KeyCode::Escape,
                },
            ],
        );
        assert!(world.resource::<InputState>().keyboard_captured_by_ui);
        let ti_e = world.resource::<UiIdIndex>().get("name_input").unwrap();
        assert!(!world.get::<UiTextInput>(ti_e).unwrap().focused);

        // Next idle frame releases keyboard capture.
        run_frame(
            &mut world,
            &[InputEvent::KeyUp {
                key: KeyCode::Escape,
            }],
        );
        assert!(!world.resource::<InputState>().keyboard_captured_by_ui);

        // Dropdown open -> select 3rd option ("High") -> auto-close.
        let dd_e = world.resource::<UiIdIndex>().get("quality_dd").unwrap();
        let (ddx, ddy) = center_of(&world, "quality_dd");
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: ddx,
                y: ddy,
            }],
        );
        assert!(world.get::<UiDropdown>(dd_e).unwrap().open);
        run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: ddx,
                y: ddy,
            }],
        );
        let dd_comp = *world.get::<UiComputedNode>(dd_e).unwrap();
        let dd_menu = world.get::<UiDropdown>(dd_e).unwrap().menu_rect(&dd_comp);
        let item_h = world.get::<UiDropdown>(dd_e).unwrap().item_height();
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: dd_menu[0] + 20.0,
                y: dd_menu[1] + item_h * 2.5,
            }],
        );
        assert!(evs.iter().any(
            |e| matches!(e, UiEvent::SelectionChanged { id, index: 2, value, .. } if id == "quality_dd" && value == "High")
        ));
        assert!(!world.get::<UiDropdown>(dd_e).unwrap().open);
    }

    #[test]
    fn scrollview_clip_rejection_wheel_scrollbar_drag_and_modal_blocking() {
        let mut world = EcsWorld::new();
        world.insert_resource(InputState::default());
        let page = AssetUid::deterministic("test", "/assets/ui/scroll_modal");

        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);

        let mut scroll = UiNodeDef {
            id: "sv".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::ScrollView {
                scroll_x: false,
                scroll_y: true,
                show_scrollbar: true,
                scrollbar_color: [0.7, 0.7, 0.7, 0.8],
            }),
            ..Default::default()
        };
        scroll.style.width = UiVal::Px(200.0);
        scroll.style.height = UiVal::Px(100.0);
        scroll.style.flex_direction = UiFlexDirection::Column;
        scroll.style.overflow_y = UiOverflowAxis::Scroll;

        let mut top_btn = UiNodeDef {
            id: "top_btn".into(),
            parent: Some("sv".into()),
            background: Some([0.2, 0.4, 0.8, 1.0]),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: None,
                pressed_color: None,
                disabled_color: None,
            }),
            ..Default::default()
        };
        top_btn.style.width = UiVal::Px(160.0);
        top_btn.style.height = UiVal::Px(80.0);
        top_btn.style.flex_shrink = 0.0;

        let mut clipped_btn = UiNodeDef {
            id: "clipped_btn".into(),
            parent: Some("sv".into()),
            background: Some([0.2, 0.7, 0.4, 1.0]),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: None,
                pressed_color: None,
                disabled_color: None,
            }),
            ..Default::default()
        };
        clipped_btn.style.width = UiVal::Px(160.0);
        clipped_btn.style.height = UiVal::Px(120.0);
        clipped_btn.style.flex_shrink = 0.0;

        // Open Modal overlay covering viewport
        let mut modal = UiNodeDef {
            id: "pause_modal".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Modal {
                open: false,
                close_on_backdrop: true,
                close_on_escape: true,
                scrim_color: [0.0, 0.0, 0.0, 0.6],
            }),
            ..Default::default()
        };
        modal.style.position_type = UiPositionType::Absolute;
        modal.style.left = UiVal::Px(0.0);
        modal.style.top = UiVal::Px(0.0);
        modal.style.width = UiVal::Percent(100.0);
        modal.style.height = UiVal::Percent(100.0);

        let layout = UiLayoutAsset {
            name: "ScrollModal".into(),
            default_font: None,
            nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                root,
                scroll,
                top_btn,
                clipped_btn,
                modal,
            ]),
        };
        mount_ui_layout(&mut world, page, &layout).unwrap();
        run_frame(&mut world, &[]);

        // Clicking clipped_btn below the ScrollView clip boundary (y = 140) must NOT trigger Click.
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: 50.0,
                y: 140.0,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: 50.0,
                y: 140.0,
            }],
        );
        assert!(evs.is_empty(), "out-of-clip click must be rejected");

        // Wheel scroll down reveals clipped_btn inside the visible [0..100] viewport.
        run_frame(
            &mut world,
            &[
                InputEvent::PointerMove { x: 50.0, y: 50.0 },
                InputEvent::Wheel { dx: 0.0, dy: -3.0 },
            ],
        );
        let sv_e = world.resource::<UiIdIndex>().get("sv").unwrap();
        assert!(world.get::<UiScrollPosition>(sv_e).unwrap().y >= 90.0);

        // Now clicking at (50, 50) hits clipped_btn!
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: 50.0,
                y: 50.0,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: 50.0,
                y: 50.0,
            }],
        );
        assert!(evs.iter().any(|e| matches!(e, UiEvent::Click { id, .. } if id == "clipped_btn")));

        // Scrollbar drag on right edge (x = 196) drags scroll back up to 0.
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: 196.0,
                y: 80.0,
            }],
        );
        run_frame(&mut world, &[InputEvent::PointerMove { x: 196.0, y: 10.0 }]);
        run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: 196.0,
                y: 10.0,
            }],
        );
        assert!(world.get::<UiScrollPosition>(sv_e).unwrap().y < 10.0);

        // Open Modal -> strictly blocks clicking top_btn underneath, and Esc closes Modal!
        let modal_e = world.resource::<UiIdIndex>().get("pause_modal").unwrap();
        world.get_mut::<UiModal>(modal_e).unwrap().open = true;
        run_frame(&mut world, &[]);

        // Clicking on top_btn's coordinates hits modal scrim (which closes modal on backdrop click),
        // NEVER firing top_btn's Click!
        let (tbx, tby) = center_of(&world, "top_btn");
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: tbx,
                y: tby,
            }],
        );
        assert!(world.resource::<InputState>().pointer_captured_by_ui);
        assert!(matches!(evs.as_slice(), [UiEvent::ModalClosed { id, .. }] if id == "pause_modal"));
        assert!(!world.get::<UiModal>(modal_e).unwrap().open);

        // Re-open Modal and test Esc close + keyboard capture.
        world.get_mut::<UiModal>(modal_e).unwrap().open = true;
        run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: tbx,
                y: tby,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::KeyDown {
                key: KeyCode::Escape,
            }],
        );
        assert!(world.resource::<InputState>().keyboard_captured_by_ui);
        assert!(matches!(evs.as_slice(), [UiEvent::ModalClosed { id, .. }] if id == "pause_modal"));
        assert!(!world.get::<UiModal>(modal_e).unwrap().open);
    }

    #[test]
    fn hit_test_modes_auto_passthrough_opaque_blocking_and_bugs() {
        use crate::fileloader::cooked::{
            UiImageDef, UiImageScaleMode, UiPositionType, UiVal, UiWidgetDef,
        };
        use crate::fileloader::ui_asset::UiHitTestMode;
        use crate::input::{PointerId, TouchPhase};

        let mut world = EcsWorld::new();
        world.insert_resource(InputState::default());
        let page = AssetUid::deterministic("test", "/assets/ui/hittest");
        let tex = AssetUid::deterministic("test", "/assets/textures/vignette.png");

        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);

        // Button at (10, 10, 100x40)
        let mut under_btn = UiNodeDef {
            id: "under_btn".into(),
            parent: Some("root".into()),
            background: Some([0.2, 0.5, 0.9, 1.0]),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: None,
                pressed_color: None,
                disabled_color: None,
            }),
            ..Default::default()
        };
        under_btn.style.position_type = UiPositionType::Absolute;
        under_btn.style.left = UiVal::Px(10.0);
        under_btn.style.top = UiVal::Px(10.0);
        under_btn.style.width = UiVal::Px(100.0);
        under_btn.style.height = UiVal::Px(40.0);

        // Opaque non-interactive panel covering under_btn (must block clicks from reaching under_btn!)
        let mut cover_panel = UiNodeDef {
            id: "cover_panel".into(),
            parent: Some("root".into()),
            background: Some([0.1, 0.1, 0.1, 0.95]),
            ..Default::default()
        };
        cover_panel.style.position_type = UiPositionType::Absolute;
        cover_panel.style.left = UiVal::Px(10.0);
        cover_panel.style.top = UiVal::Px(10.0);
        cover_panel.style.width = UiVal::Px(50.0);
        cover_panel.style.height = UiVal::Px(40.0);

        // Full-screen decorative UiImage (Auto -> MUST pass through!)
        let mut vignette = UiNodeDef {
            id: "vignette".into(),
            parent: Some("root".into()),
            image: Some(UiImageDef {
                texture: tex,
                tint: [1.0; 4],
                scale_mode: UiImageScaleMode::Stretch,
            }),
            ..Default::default()
        };
        vignette.style.position_type = UiPositionType::Absolute;
        vignette.style.left = UiVal::Px(0.0);
        vignette.style.top = UiVal::Px(0.0);
        vignette.style.width = UiVal::Percent(100.0);
        vignette.style.height = UiVal::Percent(100.0);

        // Ignored container with a button inside (Ignore prunes entire subtree!)
        let mut ignored_box = UiNodeDef {
            id: "ignored_box".into(),
            parent: Some("root".into()),
            hit_test: UiHitTestMode::Ignore,
            ..Default::default()
        };
        ignored_box.style.position_type = UiPositionType::Absolute;
        ignored_box.style.left = UiVal::Px(200.0);
        ignored_box.style.top = UiVal::Px(10.0);
        ignored_box.style.width = UiVal::Px(100.0);
        ignored_box.style.height = UiVal::Px(40.0);

        let mut ignored_btn = UiNodeDef {
            id: "ignored_btn".into(),
            parent: Some("ignored_box".into()),
            background: Some([0.8, 0.2, 0.2, 1.0]),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: None,
                pressed_color: None,
                disabled_color: None,
            }),
            ..Default::default()
        };
        ignored_btn.style.width = UiVal::Percent(100.0);
        ignored_btn.style.height = UiVal::Percent(100.0);

        // Second button for Tab focus & multi-touch
        let mut action_btn = UiNodeDef {
            id: "action_btn".into(),
            parent: Some("root".into()),
            background: Some([0.2, 0.8, 0.3, 1.0]),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: None,
                pressed_color: None,
                disabled_color: None,
            }),
            ..Default::default()
        };
        action_btn.style.position_type = UiPositionType::Absolute;
        action_btn.style.left = UiVal::Px(350.0);
        action_btn.style.top = UiVal::Px(10.0);
        action_btn.style.width = UiVal::Px(100.0);
        action_btn.style.height = UiVal::Px(40.0);

        let layout = UiLayoutAsset {
            name: "HitTest".into(),
            default_font: None,
            nodes: UiLayoutAsset::records(vec![
                root,
                under_btn,
                cover_panel,
                vignette,
                ignored_box,
                ignored_btn,
                action_btn,
            ]),
        };
        mount_ui_layout(&mut world, page, &layout).unwrap();
        run_frame(&mut world, &[]);

        // 1. Decorative vignette passes through in open space (600, 300).
        run_frame(&mut world, &[InputEvent::PointerMove { x: 600.0, y: 300.0 }]);
        assert!(!world.resource::<InputState>().pointer_captured_by_ui);

        // 2. Clicking cover_panel at (25, 25) MUST be captured by panel and NOT fire under_btn Click!
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: 25.0,
                y: 25.0,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: 25.0,
                y: 25.0,
            }],
        );
        assert!(world.resource::<InputState>().pointer_captured_by_ui);
        assert!(!evs.iter().any(|e| matches!(e, UiEvent::Click { id, .. } if id == "under_btn")));

        // 3. Exposed right half of under_btn at (85, 25) fires Click through decorative vignette.
        run_frame(
            &mut world,
            &[InputEvent::PointerDown {
                button: MouseButton::Left,
                x: 85.0,
                y: 25.0,
            }],
        );
        let evs = run_frame(
            &mut world,
            &[InputEvent::PointerUp {
                button: MouseButton::Left,
                x: 85.0,
                y: 25.0,
            }],
        );
        assert!(evs.iter().any(|e| matches!(e, UiEvent::Click { id, .. } if id == "under_btn")));

        // 4. Ignore subtree prunes ignored_btn.
        run_frame(&mut world, &[InputEvent::PointerMove { x: 250.0, y: 25.0 }]);
        assert!(!world.resource::<InputState>().pointer_captured_by_ui);

        // 5. PointerLeave clears Hovered state and pointer_captured_by_ui.
        let btn_e = world.resource::<UiIdIndex>().get("action_btn").unwrap();
        run_frame(&mut world, &[InputEvent::PointerMove { x: 400.0, y: 25.0 }]);
        assert_eq!(*world.get::<UiInteraction>(btn_e).unwrap(), UiInteraction::Hovered);
        let leave_evs = run_frame(&mut world, &[InputEvent::PointerLeave]);
        assert_eq!(*world.get::<UiInteraction>(btn_e).unwrap(), UiInteraction::None);
        assert!(!world.resource::<InputState>().pointer_captured_by_ui);
        assert!(leave_evs.iter().any(|e| matches!(e, UiEvent::HoverExit { id, .. } if id == "action_btn")));

        // 6. Cursor lock suppresses hover & pointer capture.
        run_frame(
            &mut world,
            &[
                InputEvent::CursorLockChanged { locked: true },
                InputEvent::PointerMove { x: 400.0, y: 25.0 },
            ],
        );
        assert!(!world.resource::<InputState>().pointer_captured_by_ui);
        assert_eq!(*world.get::<UiInteraction>(btn_e).unwrap(), UiInteraction::None);
        run_frame(&mut world, &[InputEvent::CursorLockChanged { locked: false }]);

        // 7. Multi-touch: finger 1 drags open space, finger 2 clicks action_btn without polluting mouse Left.
        run_frame(
            &mut world,
            &[
                InputEvent::TouchStart { id: 1, x: 600.0, y: 300.0 },
                InputEvent::TouchStart { id: 2, x: 400.0, y: 25.0 },
            ],
        );
        {
            let input = world.resource::<InputState>();
            assert!(!input.is_mouse_down(MouseButton::Left));
            assert!(!input.is_pointer_captured(PointerId::Touch { id: 1 }));
            assert!(input.is_pointer_captured(PointerId::Touch { id: 2 }));
            assert_eq!(input.touch(1).unwrap().phase, TouchPhase::Started);
        }
        let touch_evs = run_frame(
            &mut world,
            &[
                InputEvent::TouchMove { id: 1, x: 620.0, y: 310.0 },
                InputEvent::TouchEnd { id: 2, x: 400.0, y: 25.0 },
            ],
        );
        assert!(touch_evs.iter().any(|e| matches!(e, UiEvent::Click { id, .. } if id == "action_btn")));
        {
            let input = world.resource::<InputState>();
            assert_eq!(input.touch(1).unwrap().delta, [20.0, 10.0]);
            assert_eq!(input.touch(1).unwrap().phase, TouchPhase::Moved);
            assert!(input.touch(2).is_none());
            assert_eq!(input.ended_touch(2).unwrap().phase, TouchPhase::Ended);
        }

        // 8. Tab focus navigation + Enter activation.
        let tab1 = run_frame(&mut world, &[InputEvent::KeyDown { key: KeyCode::Tab }]);
        assert!(tab1.iter().any(|e| matches!(e, UiEvent::FocusGained { id, .. } if id == "under_btn")));
        run_frame(&mut world, &[InputEvent::KeyUp { key: KeyCode::Tab }]);
        let tab2 = run_frame(&mut world, &[InputEvent::KeyDown { key: KeyCode::Tab }]);
        assert!(tab2.iter().any(|e| matches!(e, UiEvent::FocusGained { id, .. } if id == "action_btn")));
        let act = run_frame(&mut world, &[InputEvent::KeyDown { key: KeyCode::Enter }]);
        assert!(act.iter().any(|e| matches!(e, UiEvent::Click { id, .. } if id == "action_btn")));

        // 9. UiEventQueue only holds the current frame's events (no unbounded leak).
        run_frame(&mut world, &[]);
        assert!(world.resource::<UiEventQueue>().events.is_empty());
    }
}
