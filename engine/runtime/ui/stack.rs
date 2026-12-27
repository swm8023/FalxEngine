//! `UiStack` Z-order extraction (`UiGlobalZIndex`, `UiZIndex`, tree pre-order)
//! and active modal barrier / open dropdown tracking.

use crate::ecs::{BevyChildren as Children, ChildOf, EcsWorld, Entity, Resource, With};
use crate::fileloader::cooked::UiHitTestMode;
use crate::ui::components::{
    UiComputedNode, UiDropdown, UiGlobalZIndex, UiHitTest, UiModal, UiNode, UiZIndex,
};
use std::collections::{BTreeMap, HashSet};

/// Ordered back-to-front list of all visible UI entities for both rendering and reverse hit-testing.
#[derive(Resource, Clone, Debug, Default)]
pub struct UiStack {
    /// Visible UI entities ordered back-to-front (rendering order).
    /// Hit-testing iterates in reverse (front-to-back).
    pub entities: Vec<Entity>,
    /// Topmost open `UiModal` entity, if any.
    pub active_modal: Option<Entity>,
    /// Index of `active_modal` in `entities`. All indices `< active_modal_start_index`
    /// lie beneath the modal scrim and are blocked from pointer/wheel input.
    pub active_modal_start_index: Option<usize>,
    /// Open `UiDropdown` entities in back-to-front stacking order (their floating menus render
    /// above regular nodes and receive top-priority hit-testing).
    pub open_dropdowns: Vec<Entity>,
    /// Visible entities skipped during pointer hit-testing because they or an ancestor
    /// declare `UiHitTestMode::Ignore`.
    pub hit_test_ignored: HashSet<Entity>,
}

/// Builds `UiStack` from all currently visible `UiComputedNode` entities in `world`.
pub fn build_ui_stack(world: &mut EcsWorld) -> UiStack {
    if world.component_id::<UiNode>().is_none() {
        return UiStack::default();
    }
    let mut live_ui = HashSet::new();
    let mut roots = Vec::new();
    {
        let mut q = world.query_filtered::<Entity, With<UiNode>>();
        for e in q.iter(world) {
            live_ui.insert(e);
        }
    }
    for &e in &live_ui {
        let has_ui_parent = world
            .get::<ChildOf>(e)
            .is_some_and(|p| live_ui.contains(&p.parent()));
        if !has_ui_parent {
            roots.push(e);
        }
    }
    roots.sort_by_key(|&e| super::root_order(world, e));

    // Partition subtrees into global stacking contexts keyed by `(global_z, insertion_seq)`.
    let mut contexts: BTreeMap<i32, Vec<Vec<Entity>>> = BTreeMap::new();
    let mut hit_test_ignored = HashSet::new();
    for root in roots {
        let root_gz = world.get::<UiGlobalZIndex>(root).map_or(0, |z| z.0);
        let mut bucket = Vec::new();
        collect_context(
            world,
            &live_ui,
            root,
            false,
            &mut bucket,
            &mut contexts,
            &mut hit_test_ignored,
        );
        if !bucket.is_empty() {
            contexts.entry(root_gz).or_default().push(bucket);
        }
    }

    let mut stack = UiStack {
        hit_test_ignored,
        ..UiStack::default()
    };
    for (_gz, groups) in contexts {
        for group in groups {
            for entity in group {
                let idx = stack.entities.len();
                stack.entities.push(entity);
                if world.get::<UiModal>(entity).is_some_and(|m| m.open) {
                    stack.active_modal = Some(entity);
                    stack.active_modal_start_index = Some(idx);
                }
                if world.get::<UiDropdown>(entity).is_some_and(|d| d.open) {
                    stack.open_dropdowns.push(entity);
                }
            }
        }
    }
    stack
}

fn collect_context(
    world: &EcsWorld,
    live_ui: &HashSet<Entity>,
    entity: Entity,
    ancestor_ignored: bool,
    current_bucket: &mut Vec<Entity>,
    global_contexts: &mut BTreeMap<i32, Vec<Vec<Entity>>>,
    hit_test_ignored: &mut HashSet<Entity>,
) {
    let visible = world
        .get::<UiComputedNode>(entity)
        .is_some_and(|c| c.visible);
    if !visible {
        return;
    }

    let ignored = ancestor_ignored
        || world
            .get::<UiHitTest>(entity)
            .is_some_and(|h| h.0 == UiHitTestMode::Ignore);
    if ignored {
        hit_test_ignored.insert(entity);
    }

    current_bucket.push(entity);

    let mut children: Vec<(i32, usize, Entity)> = world
        .get::<Children>(entity)
        .map(|list| {
            list.iter()
                .copied()
                .enumerate()
                .filter(|(_, child)| live_ui.contains(child))
                .map(|(ord, child)| {
                    let z = world.get::<UiZIndex>(child).map_or(0, |z| z.0);
                    (z, ord, child)
                })
                .collect()
        })
        .unwrap_or_default();

    // Sort siblings stably by `(UiZIndex, authored_order)`.
    children.sort_by_key(|&(z, ord, _)| (z, ord));

    for (_, _, child) in children {
        if let Some(gz) = world.get::<UiGlobalZIndex>(child) {
            let child_visible = world
                .get::<UiComputedNode>(child)
                .is_some_and(|c| c.visible);
            if child_visible {
                let mut sub_bucket = Vec::new();
                collect_context(
                    world,
                    live_ui,
                    child,
                    ignored,
                    &mut sub_bucket,
                    global_contexts,
                    hit_test_ignored,
                );
                if !sub_bucket.is_empty() {
                    global_contexts.entry(gz.0).or_default().push(sub_bucket);
                }
            }
        } else {
            collect_context(
                world,
                live_ui,
                child,
                ignored,
                current_bucket,
                global_contexts,
                hit_test_ignored,
            );
        }
    }
}
