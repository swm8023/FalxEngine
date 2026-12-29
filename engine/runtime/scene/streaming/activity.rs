//! Publish a single activity result at the simulation and file commit boundaries.
//! Visibility, load policy and explicit holds are deliberately separate inputs.
use super::{DataLayerMembership, LevelActivity, Scratch, SourceActivity, WorldStreamingState};
use crate::ecs::{
    Component, DetectChanges, DetectChangesMut, EcsWorld, Entity, Query, Ref, RemovedComponents,
    Res, Resource, entity::EntityHashSet, prelude::ContiguousRef, system::SystemState,
};
use std::collections::{HashMap, HashSet};

/// Only conditional entities require this byte. Removing the last gate leaves
/// an active result, so changing policy never has to migrate a row to publish it.
#[derive(Component, Default, Debug, Clone, Copy, PartialEq, Eq)]
#[component(summary_tick)]
pub struct StreamingActivity(u8);

impl StreamingActivity {
    const LEVEL: u8 = 1;
    const SOURCE: u8 = 2;
    const LAYER: u8 = 4;

    pub fn is_active(&self) -> bool {
        self.0 == 0
    }
}

/// Read the last published result. A live, unconditional entity defaults to active.
pub fn active(ecs: &EcsWorld, entity: Entity) -> bool {
    ecs.get_entity(entity).is_ok_and(|row| {
        row.get::<StreamingActivity>()
            .is_none_or(StreamingActivity::is_active)
    })
}

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Activity<'w, 's>(Query<'w, 's, Option<&'static StreamingActivity>>);

impl Activity<'_, '_> {
    pub(crate) fn active(&self, entity: Entity) -> bool {
        self.0
            .get(entity)
            .is_ok_and(|a| a.is_none_or(StreamingActivity::is_active))
    }
}

/// Cumulative so several barriers in the same frame can share one measurement.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityStats {
    /// Individual component timestamps read after the table summary check.
    pub input_ticks: usize,
    /// Memberships visited through the reverse index for toggled layers.
    pub layer_visits: usize,
    /// Live rows whose conditions were evaluated, once per barrier.
    pub evaluated: usize,
    /// Effective activity changes, excluding changes to an already blocked mask.
    pub transitions: usize,
}

#[derive(Default)]
struct Index {
    layers: Option<HashSet<u16>>,
    members: HashMap<u16, EntityHashSet>,
    dirty: Vec<Entity>,
}

impl Index {
    fn forget(&mut self, entity: Entity) {
        // Membership can also be edited through get_mut. Keep just the
        // inverted index, without duplicating the layer list on every row.
        self.members.retain(|_, members| {
            members.remove(&entity);
            !members.is_empty()
        });
    }

    fn toggles(&mut self, layers: Option<&HashSet<u16>>, stats: &mut ActivityStats) {
        if self.layers.as_ref() == layers {
            return;
        }
        for (&id, members) in &self.members {
            if self.layers.as_ref().is_none_or(|set| set.contains(&id))
                != layers.is_none_or(|set| set.contains(&id))
            {
                stats.layer_visits += members.len();
                self.dirty.extend(members.iter().copied());
            }
        }
        self.layers = layers.cloned();
    }
}

// Changed<T> normally tests every row. Summary ticks let a stationary world
// skip the entire column, including for direct get_mut and query edits.
pub(super) fn visit_changed<T: Component>(
    rows: &Query<(Entity, Ref<T>)>,
    mut visit: impl FnMut(Entity, &T, bool),
) -> usize {
    let mut examined = 0;
    if let Ok(tables) = rows.contiguous_iter() {
        for (entities, column) in tables {
            let (values, ticks) = ContiguousRef::split(column);
            if ticks.summary_tick_is_changed() == Some(false) {
                continue;
            }
            examined += entities.len();
            for (i, changed) in ticks.is_changed_iter().enumerate() {
                if changed {
                    let added = ticks.added()[i].is_newer_than(ticks.last_run(), ticks.this_run());
                    visit(entities[i], &values[i], added);
                }
            }
        }
    } else {
        // Sparse disabling filters can make contiguous iteration unavailable.
        for (entity, input) in rows {
            examined += 1;
            if input.is_changed() {
                visit(entity, &input, input.is_added());
            }
        }
    }
    examined
}

#[derive(crate::ecs::system::SystemParam)]
struct Inputs<'w, 's> {
    levels: Query<'w, 's, (Entity, Ref<'static, LevelActivity>)>,
    sources: Query<'w, 's, (Entity, Ref<'static, SourceActivity>)>,
    layers: Query<'w, 's, (Entity, Ref<'static, DataLayerMembership>)>,
    removed_levels: RemovedComponents<'w, 's, LevelActivity>,
    removed_sources: RemovedComponents<'w, 's, SourceActivity>,
    removed_layers: RemovedComponents<'w, 's, DataLayerMembership>,
    results: Query<'w, 's, &'static mut StreamingActivity>,
    state: Option<Res<'w, WorldStreamingState>>,
}

impl Inputs<'_, '_> {
    fn publish(&mut self, index: &mut Index, stats: &mut ActivityStats) {
        index.dirty.clear();
        index.dirty.extend(self.removed_levels.read());
        index.dirty.extend(self.removed_sources.read());
        for e in self.removed_layers.read() {
            index.forget(e);
            index.dirty.push(e);
        }
        let state = self.state.as_deref();
        index.toggles(state.map(|s| &s.active_data_layers), stats);
        stats.input_ticks += visit_changed(&self.levels, |e, _, _| index.dirty.push(e));
        stats.input_ticks += visit_changed(&self.sources, |e, _, _| index.dirty.push(e));
        stats.input_ticks += visit_changed(&self.layers, |e, membership, added| {
            if !added {
                index.forget(e);
            }
            for &id in &membership.layer_ids {
                index.members.entry(id).or_default().insert(e);
            }
            index.dirty.push(e);
        });
        index.dirty.sort_unstable();
        index.dirty.dedup();
        for &e in &index.dirty {
            let Ok(mut result) = self.results.get_mut(e) else {
                continue;
            };
            stats.evaluated += 1;
            let mut blocked = 0;
            if self.levels.get(e).is_ok_and(|(_, a)| !a.0) {
                blocked |= StreamingActivity::LEVEL;
            }
            if self.sources.get(e).is_ok_and(|(_, a)| !a.0) {
                blocked |= StreamingActivity::SOURCE;
            }
            if let Some(state) = state
                && let Ok((_, membership)) = self.layers.get(e)
                && !state.layers_match_active(&membership.layer_ids)
            {
                blocked |= StreamingActivity::LAYER;
            }
            // Consumers only need invalidating on the first blocker and last release.
            if result.is_active() != (blocked == 0) {
                stats.transitions += 1;
                result.set_changed();
            }
            result.bypass_change_detection().0 = blocked;
        }
    }
}

struct Work {
    inputs: SystemState<Inputs<'static, 'static>>,
    index: Index,
}

/// Call after a complete structural commit, before its first consumer. All
/// entry points share the same change tick, removal cursors and layer index.
#[allow(non_snake_case)]
pub fn StreamingActivitySystem(ecs: &mut EcsWorld) {
    let mut work = Scratch::<Work>::take(ecs).unwrap_or_else(|| {
        Box::new(Work {
            inputs: SystemState::new(ecs),
            index: Index::default(),
        })
    });
    let mut stats = *ecs.get_resource_or_init::<ActivityStats>();
    work.inputs
        .get_mut(ecs)
        .unwrap()
        .publish(&mut work.index, &mut stats);
    ecs.resource_mut::<ActivityStats>().set_if_neq(stats);
    Scratch::put(ecs, work);
}
