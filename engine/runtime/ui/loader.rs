//! Mounts and unmounts cooked `.ui.toml` (`UiLayoutAsset`) hierarchies inside `EcsWorld`.

use crate::ecs::{EcsWorld, Entity};
use crate::fileloader::cooked::{UiLayoutAsset, UiOverflowAxis, UiWidgetDef};
use crate::fileloader::uid::AssetUid;
use crate::foundation::{Error, Result};
use crate::scene::hierarchy;
use crate::ui::components::{
    UiBackgroundColor, UiBorder, UiBorderRadius, UiButton, UiCheckbox, UiComputedNode, UiDropdown,
    UiGlobalZIndex, UiHitTest, UiId, UiIdIndex, UiImage, UiInteraction, UiModal, UiNode, UiOutline,
    UiProgressBar, UiRadioButton, UiRadioGroup, UiRoot, UiScrollPosition, UiScrollView, UiSlider,
    UiText, UiTextInput, UiToggle, UiVisible, UiZIndex,
};
use std::collections::HashMap;

/// Instantiates every node of `layout` as hierarchical ECS entities inside `world`.
/// Re-mounting the same `page_uid` cleanly despawns its prior entities first.
pub fn mount_ui_layout(
    world: &mut EcsWorld,
    page_uid: AssetUid,
    layout: &UiLayoutAsset,
) -> Result<Vec<Entity>> {
    layout.validate()?;
    let nodes = layout.projected_nodes()?;
    unmount_ui_layout(world, page_uid);

    let order = world
        .get_resource::<UiIdIndex>()
        .map_or(0, |idx| idx.next_order);
    let mut id_to_entity: HashMap<&str, Entity> = HashMap::with_capacity(layout.nodes.len());
    let mut root_entities = Vec::new();
    let mut spawned_ids: Vec<(String, Entity)> = Vec::with_capacity(layout.nodes.len());

    for def in &nodes {
        let mut node = UiNode::from(def.style.clone());
        if let Some(UiWidgetDef::ScrollView {
            scroll_x, scroll_y, ..
        }) = &def.widget
        {
            if *scroll_x && node.overflow_x == UiOverflowAxis::Visible {
                node.overflow_x = UiOverflowAxis::Scroll;
            }
            if *scroll_y && node.overflow_y == UiOverflowAxis::Visible {
                node.overflow_y = UiOverflowAxis::Scroll;
            }
        }

        let mut ec = world.spawn((
            super::UiInstance(page_uid, order, spawned_ids.len() as u32),
            UiId(def.id.clone()),
            UiVisible(def.visible),
            node,
            UiZIndex(def.z_index),
            UiHitTest(def.hit_test),
            UiInteraction::None,
            UiComputedNode::default(),
        ));

        if def.parent.is_none() {
            ec.insert(UiRoot { page_uid });
        }
        if let Some(gz) = def.global_z_index {
            ec.insert(UiGlobalZIndex(gz));
        }
        if let Some(bg) = def.background {
            ec.insert(UiBackgroundColor(bg));
        }
        if let Some(border) = def.border {
            ec.insert(UiBorder {
                width: border.width,
                color: border.color,
            });
            ec.insert(UiBorderRadius(border.radius));
        }
        if let Some(outline) = def.outline {
            ec.insert(UiOutline {
                width: outline.width,
                offset: outline.offset,
                color: outline.color,
            });
        }
        if let Some(img) = def.image {
            ec.insert(UiImage {
                texture: img.texture,
                tint: img.tint,
                scale_mode: img.scale_mode,
            });
        }
        if let Some(txt) = &def.text {
            ec.insert(UiText {
                content: txt.content.clone(),
                font: txt.font.or(layout.default_font),
                size: txt.size,
                line_height: txt.line_height,
                color: txt.color,
                align: txt.align,
                wrap: txt.wrap,
            });
        }
        if let Some(widget) = &def.widget {
            match widget {
                UiWidgetDef::Button {
                    disabled,
                    hover_color,
                    pressed_color,
                    disabled_color,
                } => {
                    ec.insert(UiButton {
                        disabled: *disabled,
                        hover_color: *hover_color,
                        pressed_color: *pressed_color,
                        disabled_color: *disabled_color,
                    });
                    if *disabled {
                        ec.insert(UiInteraction::Disabled);
                    }
                }
                UiWidgetDef::ProgressBar {
                    value,
                    fill_color,
                    vertical,
                } => {
                    ec.insert(UiProgressBar {
                        value: value.clamp(0.0, 1.0),
                        fill_color: *fill_color,
                        vertical: *vertical,
                    });
                }
                UiWidgetDef::Slider {
                    min,
                    max,
                    value,
                    step,
                    vertical,
                    fill_color,
                    thumb_color,
                    disabled,
                } => {
                    let mut slider = UiSlider {
                        min: *min,
                        max: *max,
                        value: *value,
                        step: *step,
                        vertical: *vertical,
                        fill_color: *fill_color,
                        thumb_color: *thumb_color,
                        disabled: *disabled,
                        dragging: false,
                    };
                    slider.value = slider.clamp_and_snap(slider.value);
                    ec.insert(slider);
                    if *disabled {
                        ec.insert(UiInteraction::Disabled);
                    }
                }
                UiWidgetDef::Checkbox {
                    checked,
                    check_color,
                    disabled,
                } => {
                    ec.insert(UiCheckbox {
                        checked: *checked,
                        check_color: *check_color,
                        disabled: *disabled,
                    });
                    if *disabled {
                        ec.insert(UiInteraction::Disabled);
                    }
                }
                UiWidgetDef::Toggle {
                    checked,
                    on_color,
                    off_color,
                    knob_color,
                    disabled,
                } => {
                    ec.insert(UiToggle {
                        checked: *checked,
                        on_color: *on_color,
                        off_color: *off_color,
                        knob_color: *knob_color,
                        disabled: *disabled,
                    });
                    if *disabled {
                        ec.insert(UiInteraction::Disabled);
                    }
                }
                UiWidgetDef::RadioGroup { selected } => {
                    ec.insert(UiRadioGroup {
                        selected: selected.clone(),
                    });
                }
                UiWidgetDef::RadioButton {
                    group,
                    value,
                    dot_color,
                    disabled,
                } => {
                    ec.insert(UiRadioButton {
                        group: group.clone(),
                        value: value.clone(),
                        dot_color: *dot_color,
                        disabled: *disabled,
                    });
                    if *disabled {
                        ec.insert(UiInteraction::Disabled);
                    }
                }
                UiWidgetDef::ScrollView {
                    scroll_x,
                    scroll_y,
                    show_scrollbar,
                    scrollbar_color,
                } => {
                    ec.insert((
                        UiScrollView {
                            scroll_x: *scroll_x,
                            scroll_y: *scroll_y,
                            show_scrollbar: *show_scrollbar,
                            scrollbar_color: *scrollbar_color,
                            ..Default::default()
                        },
                        UiScrollPosition::default(),
                    ));
                }
                UiWidgetDef::TextInput {
                    value,
                    placeholder,
                    max_len,
                    disabled,
                    text_color,
                    placeholder_color,
                    font_size,
                } => {
                    let caret = value.chars().count();
                    ec.insert(UiTextInput {
                        value: value.clone(),
                        placeholder: placeholder.clone(),
                        max_len: *max_len,
                        disabled: *disabled,
                        focused: false,
                        caret,
                        selection_anchor: None,
                        caret_blink: 0.0,
                        text_color: *text_color,
                        placeholder_color: *placeholder_color,
                        font_size: *font_size,
                    });
                    if *disabled {
                        ec.insert(UiInteraction::Disabled);
                    }
                }
                UiWidgetDef::Dropdown {
                    options,
                    selected,
                    disabled,
                    menu_bg,
                    highlight_color,
                    text_color,
                    font_size,
                } => {
                    let clamped_selected = if options.is_empty() {
                        0
                    } else {
                        (*selected).min(options.len() - 1)
                    };
                    ec.insert(UiDropdown {
                        options: options.clone(),
                        selected: clamped_selected,
                        open: false,
                        hovered_option: None,
                        disabled: *disabled,
                        menu_bg: *menu_bg,
                        highlight_color: *highlight_color,
                        text_color: *text_color,
                        font_size: *font_size,
                    });
                    if *disabled {
                        ec.insert(UiInteraction::Disabled);
                    }
                }
                UiWidgetDef::Modal {
                    open,
                    close_on_backdrop,
                    close_on_escape,
                    scrim_color,
                } => {
                    ec.insert(UiModal {
                        open: *open,
                        close_on_backdrop: *close_on_backdrop,
                        close_on_escape: *close_on_escape,
                        scrim_color: *scrim_color,
                    });
                    // Ensure modals default to an elevated global stacking context when unspecified.
                    if def.global_z_index.is_none() {
                        ec.insert(UiGlobalZIndex(1000));
                    }
                }
            }
        }

        let entity = ec.id();
        layout.nodes[spawned_ids.len()].install(world, entity)?;
        id_to_entity.insert(def.id.as_str(), entity);
        spawned_ids.push((def.id.clone(), entity));
        if def.parent.is_none() {
            root_entities.push(entity);
        }
    }

    // Definition rows can arrive in a different order than their authored keys.
    let mut links = Vec::new();
    for def in &nodes {
        if let Some(parent_id) = &def.parent {
            let child = id_to_entity[def.id.as_str()];
            let parent = *id_to_entity.get(parent_id.as_str()).ok_or_else(|| {
                Error(format!(
                    "UI node '{}' references missing parent '{}'",
                    def.id, parent_id
                ))
            })?;
            let order = world
                .get::<crate::scene::components::Hierarchy>(child)
                .unwrap()
                .order;
            links.push((child, parent, order));
        }
    }

    hierarchy::attach_ordered(world, &mut links)?;

    if !world.contains_resource::<UiIdIndex>() {
        world.insert_resource(UiIdIndex::default());
    }
    let mut index = world.resource_mut::<UiIdIndex>();
    index.next_order = order + 1;
    for (row, (_, e)) in layout.nodes.iter().zip(&spawned_ids) {
        index.by_persistent.insert((page_uid, row.id), *e);
    }
    index
        .by_page
        .insert(page_uid, spawned_ids.into_iter().collect());
    index.pages.insert(page_uid, root_entities.clone());

    Ok(root_entities)
}

/// Despawns all entities belonging to `page_uid` and removes their IDs from `UiIdIndex`.
pub fn unmount_ui_layout(world: &mut EcsWorld, page_uid: AssetUid) -> usize {
    let roots = if let Some(mut index) = world.get_resource_mut::<UiIdIndex>() {
        index.pages.remove(&page_uid).unwrap_or_default()
    } else {
        Vec::new()
    };
    if roots.is_empty() {
        return 0;
    }

    // A page can be temporarily parented to a widget on another page. Its
    // own index, focus and queued events must survive unloading the host.
    let mut survivors = Vec::new();
    let mut removed = std::collections::HashSet::new();
    for &root in &roots {
        removed.extend(hierarchy::subtree_if(world, root, |e| {
            if world
                .get::<super::UiInstance>(e)
                .is_some_and(|i| i.0 != page_uid)
            {
                survivors.push(e);
                false
            } else {
                true
            }
        }));
    }
    for e in survivors {
        hierarchy::reparent(world, e, None, None).expect("live UI page");
    }
    let mut index = world.resource_mut::<UiIdIndex>();
    index.by_page.remove(&page_uid);
    index.by_persistent.retain(|(p, _), _| *p != page_uid);
    if let Some(mut queue) = world.get_resource_mut::<super::UiEventQueue>() {
        queue.events.retain(|ev| !removed.contains(&ev.entity()));
    }
    if let Some(mut focus) = world.get_resource_mut::<super::UiFocus>() {
        focus.purge_entities(&removed);
    }
    let removed_count = removed.len();
    for root in roots {
        if world.entities().contains(root) {
            world.despawn(root);
        }
    }
    removed_count
}

/// Despawns all mounted UI hierarchies and clears `UiIdIndex`.
pub fn clear_all_ui(world: &mut EcsWorld) {
    let page_uids: Vec<AssetUid> = world
        .get_resource::<UiIdIndex>()
        .map(|idx| idx.pages.keys().copied().collect())
        .unwrap_or_default();
    for uid in page_uids {
        unmount_ui_layout(world, uid);
    }
    if let Some(mut index) = world.get_resource_mut::<UiIdIndex>() {
        index.by_page.clear();
        index.pages.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fileloader::cooked::UiNodeDef, scene::components::Hierarchy};

    #[test]
    fn hierarchy_ui_honors_sibling_keys_and_keeps_an_independent_page() {
        let mut ecs = EcsWorld::new();
        let page = AssetUid::deterministic("ui", "page");
        let other = AssetUid::deterministic("ui", "other");
        let mut layout = UiLayoutAsset {
            name: "page".into(),
            default_font: None,
            nodes: UiLayoutAsset::records(vec![
                UiNodeDef {
                    id: "root".into(),
                    ..Default::default()
                },
                UiNodeDef {
                    id: "a".into(),
                    parent: Some("root".into()),
                    ..Default::default()
                },
                UiNodeDef {
                    id: "b".into(),
                    parent: Some("root".into()),
                    ..Default::default()
                },
                UiNodeDef {
                    id: "leaf".into(),
                    parent: Some("a".into()),
                    ..Default::default()
                },
            ]),
        };
        layout.nodes[1].put(Hierarchy {
            parent: Some(1),
            order: 30,
        });
        let root = mount_ui_layout(&mut ecs, page, &layout).unwrap()[0];
        let index = ecs.resource::<UiIdIndex>();
        let [a, b, leaf] = ["a", "b", "leaf"].map(|name| index.get(name).unwrap());
        assert_eq!(
            hierarchy::subtree(&ecs, root).collect::<Vec<_>>(),
            [root, b, a, leaf]
        );
        let separate = mount_ui_layout(&mut ecs, other, &layout).unwrap()[0];
        hierarchy::reparent(&mut ecs, separate, Some(a), None).unwrap();
        assert_eq!(unmount_ui_layout(&mut ecs, page), 4);
        assert_eq!(hierarchy::subtree(&ecs, separate).count(), 4);
        assert_eq!(hierarchy::parent(&ecs, separate), None);
        assert_eq!(unmount_ui_layout(&mut ecs, other), 4);
    }
}
