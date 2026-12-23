//! Reverse Z-order UI hit-testing, modal barrier enforcement, focus management,
//! mainstream widget state machines, `UiEvent` emission, and `InputState` capture flags.

use crate::ecs::{ChildOf, EcsWorld, Entity, Resource};
use crate::input::{InputState, KeyCode, MouseButton};
use crate::ui::components::{
    ScrollDragAxis, UiBackgroundColor, UiBorder, UiButton, UiCheckbox, UiComputedNode, UiDropdown,
    UiEvent, UiEventQueue, UiId, UiIdIndex, UiImage, UiInteraction, UiModal, UiProgressBar,
    UiRadioButton, UiRadioGroup, UiScrollPosition, UiScrollView, UiSlider, UiTextInput, UiToggle,
};
use crate::ui::stack::build_ui_stack;

/// Tracks focused and actively dragged UI entities across frames.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct UiFocus {
    pub focused_text_input: Option<Entity>,
    pub active_slider: Option<Entity>,
    pub active_scroll: Option<Entity>,
    pub pressed_entity: Option<Entity>,
}

const SCROLLBAR_HIT_THICKNESS: f32 = 12.0;
const WHEEL_SCROLL_STEP_PX: f32 = 36.0;

/// Runs one UI interaction frame:
/// 1. Builds `UiStack` in Z-order (respecting `UiGlobalZIndex`, `UiZIndex`, and open `UiModal`).
/// 2. Processes open dropdown popups, active slider/scrollbar drags, reverse hit-testing,
///    wheel scrolling, widget clicks/toggles/radios, `TextInput` keyboard editing, and modal close.
/// 3. Writes `InputState.pointer_captured_by_ui` and `InputState.keyboard_captured_by_ui`.
/// 4. Appends emitted `UiEvent`s to `UiEventQueue` and returns them.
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
        return Vec::new();
    };

    let mut focus = *world.resource::<UiFocus>();
    let mut events = Vec::new();
    let mut pointer_captured = false;
    let mut keyboard_captured = false;

    // Sanitize stale focus / active drag handles.
    if let Some(e) = focus.focused_text_input {
        let valid = world.get::<UiComputedNode>(e).is_some_and(|c| c.visible)
            && world
                .get::<UiTextInput>(e)
                .is_some_and(|ti| ti.focused && !ti.disabled);
        if !valid {
            if let Some(mut ti) = world.get_mut::<UiTextInput>(e) {
                ti.focused = false;
            }
            focus.focused_text_input = None;
        }
    }
    if let Some(e) = focus.active_slider {
        let valid = world.get::<UiComputedNode>(e).is_some_and(|c| c.visible)
            && world.get::<UiSlider>(e).is_some_and(|s| !s.disabled);
        if !valid {
            if let Some(mut s) = world.get_mut::<UiSlider>(e) {
                s.dragging = false;
            }
            focus.active_slider = None;
        }
    }
    if let Some(e) = focus.active_scroll {
        let valid = world.get::<UiComputedNode>(e).is_some_and(|c| c.visible)
            && world.get::<UiScrollView>(e).is_some();
        if !valid {
            if let Some(mut sv) = world.get_mut::<UiScrollView>(e) {
                sv.dragging_axis = None;
            }
            focus.active_scroll = None;
        }
    }
    if let Some(e) = focus.pressed_entity {
        let valid = world.get::<UiComputedNode>(e).is_some_and(|c| c.visible);
        if !valid {
            focus.pressed_entity = None;
        }
    }

    let [px, py] = input.pointer_pos;
    let left_down = input.is_mouse_down(MouseButton::Left);
    let left_pressed = input.is_mouse_just_pressed(MouseButton::Left);
    let left_released = input.is_mouse_just_released(MouseButton::Left);

    // 1. Open dropdown floating menus take top hit-test priority.
    let mut dropdown_consumed_click = false;
    for &dd_entity in stack.open_dropdowns.iter().rev() {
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
            pointer_captured = true;
            let rel_y = (py - menu_rect[1]).max(0.0);
            let idx = ((rel_y / dd_snapshot.item_height()) as usize)
                .min(dd_snapshot.options.len().saturating_sub(1));
            if let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity) {
                dd.hovered_option = Some(idx);
            }
            if left_pressed && !dd_snapshot.options.is_empty() {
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
                dropdown_consumed_click = true;
                break;
            }
        } else {
            if let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity) {
                dd.hovered_option = None;
            }
            if left_pressed
                && !comp.clipped_contains(px, py)
                && let Some(mut dd) = world.get_mut::<UiDropdown>(dd_entity)
            {
                dd.open = false;
            }
        }
    }

    // 2. Active drag continuations (Slider and ScrollView scrollbar thumb).
    if let Some(slider_entity) = focus.active_slider {
        pointer_captured = true;
        if update_slider_from_pointer(world, slider_entity, px, py)
            && let Some(val) = world.get::<UiSlider>(slider_entity).map(|s| s.value)
        {
            events.push(UiEvent::ValueChanged {
                id: entity_ui_id(world, slider_entity),
                entity: slider_entity,
                value: val,
            });
        }
        if !left_down {
            if let Some(mut s) = world.get_mut::<UiSlider>(slider_entity) {
                s.dragging = false;
            }
            focus.active_slider = None;
        }
    }

    if let Some(scroll_entity) = focus.active_scroll {
        pointer_captured = true;
        update_scroll_drag(world, scroll_entity, px, py);
        if !left_down {
            if let Some(mut sv) = world.get_mut::<UiScrollView>(scroll_entity) {
                sv.dragging_axis = None;
            }
            focus.active_scroll = None;
        }
    }

    // 3. Reverse Z-order hit-testing respecting active modal barrier and clip rects.
    let min_index = stack.active_modal_start_index.unwrap_or(0);
    if stack.active_modal.is_some() {
        // An open modal's full-screen scrim strictly captures pointer, wheel, and keyboard input.
        pointer_captured = true;
        keyboard_captured = true;
    }

    let mut hit_entity: Option<Entity> = None;
    let mut hit_interactive: Option<Entity> = None;
    let mut hit_scroll: Option<Entity> = None;

    for &entity in stack.entities[min_index..].iter().rev() {
        let Some(comp) = world.get::<UiComputedNode>(entity).copied() else {
            continue;
        };
        if !comp.clipped_contains(px, py) {
            continue;
        }
        if hit_scroll.is_none() && world.get::<UiScrollView>(entity).is_some() {
            hit_scroll = Some(entity);
        }
        if hit_interactive.is_none() && is_interactive_widget(world, entity) {
            hit_interactive = Some(entity);
        }
        if hit_entity.is_none() && is_pointer_opaque(world, entity) {
            hit_entity = Some(entity);
        }
        if hit_entity.is_some() && hit_interactive.is_some() && hit_scroll.is_some() {
            break;
        }
    }

    if hit_entity.is_some() || hit_interactive.is_some() {
        pointer_captured = true;
    }

    // 4. Mouse wheel scrolling on the topmost hovered ScrollView above any modal barrier.
    if (input.wheel_delta[0].abs() > f32::EPSILON || input.wheel_delta[1].abs() > f32::EPSILON)
        && let Some(scroll_entity) = hit_scroll
        && let Some(sv) = world.get::<UiScrollView>(scroll_entity).copied()
    {
        pointer_captured = true;
        if let Some(mut sp) = world.get_mut::<UiScrollPosition>(scroll_entity) {
            if sv.scroll_x {
                sp.x = (sp.x - input.wheel_delta[0] * WHEEL_SCROLL_STEP_PX).clamp(0.0, sp.max_x);
            }
            if sv.scroll_y {
                sp.y = (sp.y - input.wheel_delta[1] * WHEEL_SCROLL_STEP_PX).clamp(0.0, sp.max_y);
            }
        }
    }

    // 5. Pointer press & release transitions.
    let active_target = hit_interactive.or(hit_entity);

    if left_pressed && !dropdown_consumed_click {
        // Blur previously focused TextInput if clicking somewhere else.
        if let Some(prev_ti) = focus.focused_text_input
            && active_target != Some(prev_ti)
        {
            if let Some(mut ti) = world.get_mut::<UiTextInput>(prev_ti) {
                ti.focused = false;
                ti.selection_anchor = None;
            }
            focus.focused_text_input = None;
        }

        // Check modal backdrop click when clicking outside the modal's inner children.
        let mut closed_modal_by_backdrop = false;
        if let Some(modal_entity) = stack.active_modal
            && (active_target.is_none() || active_target == Some(modal_entity))
        {
            if let Some(mut modal) = world.get_mut::<UiModal>(modal_entity)
                && modal.open
                && modal.close_on_backdrop
            {
                modal.open = false;
                closed_modal_by_backdrop = true;
            }
            if closed_modal_by_backdrop {
                events.push(UiEvent::ModalClosed {
                    id: entity_ui_id(world, modal_entity),
                    entity: modal_entity,
                });
            }
        }

        if !closed_modal_by_backdrop {
            // Check scrollbar thumb / track hit on hovered ScrollView first.
            let mut started_scroll_drag = false;
            if let Some(scroll_entity) = hit_scroll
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
                focus.active_scroll = Some(scroll_entity);
                started_scroll_drag = true;
            }

            if !started_scroll_drag
                && let Some(target) = active_target
                && !is_widget_disabled(world, target)
            {
                if world.get::<UiSlider>(target).is_some() {
                    if let Some(mut s) = world.get_mut::<UiSlider>(target) {
                        s.dragging = true;
                    }
                    focus.active_slider = Some(target);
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
                    if let Some(mut ti) = world.get_mut::<UiTextInput>(target) {
                        ti.focused = true;
                        ti.caret = ti.char_len();
                        ti.selection_anchor = None;
                        ti.caret_blink = 0.0;
                    }
                    focus.focused_text_input = Some(target);
                } else if world.get::<UiDropdown>(target).is_some() {
                    // Close other dropdowns, toggle this one.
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
                } else if is_clickable_widget(world, target) {
                    focus.pressed_entity = Some(target);
                }
            }
        }
    }

    if left_released {
        if let Some(pressed) = focus.pressed_entity.take()
            && input.pointer_in_viewport
            && active_target == Some(pressed)
            && !is_widget_disabled(world, pressed)
        {
            if world.get::<UiButton>(pressed).is_some() {
                events.push(UiEvent::Click {
                    id: entity_ui_id(world, pressed),
                    entity: pressed,
                });
            } else if let Some(mut cb) = world.get_mut::<UiCheckbox>(pressed) {
                cb.checked = !cb.checked;
                let checked = cb.checked;
                events.push(UiEvent::Toggled {
                    id: entity_ui_id(world, pressed),
                    entity: pressed,
                    checked,
                });
            } else if let Some(mut tg) = world.get_mut::<UiToggle>(pressed) {
                tg.checked = !tg.checked;
                let checked = tg.checked;
                events.push(UiEvent::Toggled {
                    id: entity_ui_id(world, pressed),
                    entity: pressed,
                    checked,
                });
            } else if let Some(rb) = world.get::<UiRadioButton>(pressed).cloned()
                && let Some((group_entity, group_id, idx, changed)) =
                    select_radio_option(world, pressed, &rb.group, &rb.value)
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
        if let Some(slider_entity) = focus.active_slider.take()
            && let Some(mut s) = world.get_mut::<UiSlider>(slider_entity)
        {
            s.dragging = false;
        }
        if let Some(scroll_entity) = focus.active_scroll.take()
            && let Some(mut sv) = world.get_mut::<UiScrollView>(scroll_entity)
        {
            sv.dragging_axis = None;
        }
    }

    // 6. Update UiInteraction states for all stacked visible nodes.
    for &entity in &stack.entities {
        let next_state = if is_widget_disabled(world, entity) {
            UiInteraction::Disabled
        } else if focus.pressed_entity == Some(entity)
            || focus.active_slider == Some(entity)
            || (left_down && active_target == Some(entity) && is_interactive_widget(world, entity))
        {
            UiInteraction::Pressed
        } else if active_target == Some(entity) {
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

    // 7. Keyboard handling: focused TextInput first, then topmost open Modal Esc close.
    if let Some(ti_entity) = focus.focused_text_input {
        keyboard_captured = true;
        let shift = input.is_key_down(KeyCode::ShiftLeft) || input.is_key_down(KeyCode::ShiftRight);
        let ctrl =
            input.is_key_down(KeyCode::ControlLeft) || input.is_key_down(KeyCode::ControlRight);

        let mut text_changed = false;
        let mut submitted = false;
        let mut blurred = false;
        let mut new_value = String::new();

        if let Some(mut ti) = world.get_mut::<UiTextInput>(ti_entity) {
            ti.clamp_caret();
            ti.caret_blink = (ti.caret_blink + dt.max(0.0)) % 1.0;

            if input.is_key_just_pressed(KeyCode::Escape) {
                ti.focused = false;
                ti.selection_anchor = None;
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
            focus.focused_text_input = None;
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
    } else if input.is_key_just_pressed(KeyCode::Escape)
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
            events.push(UiEvent::ModalClosed {
                id: entity_ui_id(world, modal_entity),
                entity: modal_entity,
            });
        }
    }

    world.insert_resource(focus);
    if let Some(mut input_mut) = world.get_resource_mut::<InputState>() {
        input_mut.pointer_captured_by_ui = pointer_captured;
        input_mut.keyboard_captured_by_ui = keyboard_captured;
    }
    if let Some(mut queue) = world.get_resource_mut::<UiEventQueue>() {
        queue.events.extend(events.iter().cloned());
    }
    events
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

fn is_pointer_opaque(world: &EcsWorld, entity: Entity) -> bool {
    world
        .get::<UiBackgroundColor>(entity)
        .is_some_and(|bg| bg.0[3] > 0.001)
        || world.get::<UiImage>(entity).is_some()
        || world
            .get::<UiBorder>(entity)
            .is_some_and(|b| b.width.iter().any(|&w| w > 0.0) && b.color[3] > 0.001)
        || world.get::<UiProgressBar>(entity).is_some()
        || world.get::<UiScrollView>(entity).is_some()
        || world.get::<UiModal>(entity).is_some_and(|m| m.open)
        || is_interactive_widget(world, entity)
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
        assert!(matches!(evs.as_slice(), [UiEvent::Click { id, .. }] if id == "btn"));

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
        assert!(
            matches!(evs.as_slice(), [UiEvent::ValueChanged { id, value, .. }] if id == "slider" && (*value - 50.0).abs() < 0.01)
        );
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
        assert!(
            matches!(evs.as_slice(), [UiEvent::Toggled { id, checked: true, .. }] if id == "cb")
        );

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
        assert!(
            matches!(evs.as_slice(), [UiEvent::Toggled { id, checked: true, .. }] if id == "tg")
        );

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
        assert!(
            matches!(evs.as_slice(), [UiEvent::SelectionChanged { id, value, .. }] if id == "diff_group" && value == "hard")
        );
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
        assert!(
            matches!(evs.as_slice(), [UiEvent::SelectionChanged { id, index: 2, value, .. }] if id == "quality_dd" && value == "High")
        );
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
        assert!(matches!(evs.as_slice(), [UiEvent::Click { id, .. }] if id == "clipped_btn"));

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
}
