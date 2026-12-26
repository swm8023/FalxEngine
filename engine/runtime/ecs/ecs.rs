//! Pure ECS kernel (flattened vendored `bevy_ecs`) and runtime facade.

#[cfg(target_pointer_width = "16")]
compile_error!("falx ecs cannot safely compile for a 16-bit platform.");

#[allow(warnings, clippy::all)]
pub mod archetype;
#[allow(warnings, clippy::all)]
pub mod batching;
#[allow(warnings, clippy::all)]
pub mod bundle;
#[allow(warnings, clippy::all)]
pub mod change_detection;
#[allow(warnings, clippy::all)]
pub mod component;
#[allow(warnings, clippy::all)]
pub mod entity;
#[allow(warnings, clippy::all)]
pub mod entity_disabling;
#[allow(warnings, clippy::all)]
pub mod error;
#[allow(warnings, clippy::all)]
pub mod event;
#[allow(warnings, clippy::all)]
pub mod hierarchy;
#[allow(warnings, clippy::all)]
pub mod intern;
#[allow(warnings, clippy::all)]
pub mod label;
#[allow(warnings, clippy::all)]
pub mod lifecycle;
#[allow(warnings, clippy::all)]
pub mod message;
#[allow(warnings, clippy::all)]
pub mod name;
#[allow(warnings, clippy::all)]
pub mod never;
#[allow(warnings, clippy::all)]
pub mod observer;
#[allow(warnings, clippy::all)]
pub mod query;
#[allow(warnings, clippy::all)]
pub mod relationship;
#[allow(warnings, clippy::all)]
pub mod resource;
#[allow(warnings, clippy::all)]
pub mod schedule;
#[allow(warnings, clippy::all)]
pub mod spawn;
#[allow(warnings, clippy::all)]
pub mod storage;
#[allow(warnings, clippy::all)]
pub mod system;
#[allow(warnings, clippy::all)]
pub mod template;
#[allow(warnings, clippy::all)]
pub mod traversal;
#[allow(warnings, clippy::all)]
pub mod world;

pub mod document;
pub mod fields;
#[cfg(feature = "ecs-monitor")]
pub mod monitor;

pub use crate::{bail, bevy_error, children, define_label, ensure, recursive_spawn, related};

/// The ECS prelude.
#[allow(warnings, clippy::all)]
pub mod prelude {
    #[doc(hidden)]
    pub use crate::ecs::{
        bundle::Bundle,
        change_detection::{
            ContiguousMut, ContiguousRef, DetectChanges, DetectChangesMut, Mut, Ref,
        },
        children,
        component::Component,
        entity::{ContainsEntity, Entity, EntityMapper},
        error::{BevyError, ContextExt, Result, ResultSeverityExt, Severity},
        event::{EntityEvent, Event, EventPattern},
        hierarchy::{ChildOf, ChildSpawner, ChildSpawnerCommands, Children},
        lifecycle::{Add, Despawn, Discard, Insert, Remove, RemovedComponents},
        message::{
            Message, MessageMutator, MessageReader, MessageWriter, Messages, PopulatedMessageReader,
        },
        name::{Name, NameOrEntity},
        observer::{Observer, ObserverSystemExt, On},
        query::{Added, Allow, AnyOf, Changed, Has, Or, QueryBuilder, QueryState, With, Without},
        related,
        relationship::RelationshipTarget,
        resource::Resource,
        schedule::{
            common_conditions::*, ApplyDeferred, IntoScheduleConfigs, IntoSystemSet, Schedule,
            Schedules, SystemCondition, SystemSet,
        },
        spawn::{Spawn, SpawnIter, SpawnRelated, SpawnWith, WithOneRelated, WithRelated},
        system::{
            Command, Commands, Deferred, EntityCommand, EntityCommands, If, In, InMut, InRef,
            IntoSystem, Local, NonSend, NonSendMut, ParamSet, Populated, Query, ReadOnlySystem,
            Res, ResMut, Single, System, SystemIn, SystemInput, SystemParamBuilder,
            SystemParamFunction,
        },
        template::{template, FromTemplate, Template},
        world::{EntityMut, EntityRef, EntityWorldMut, FromWorld, World},
    };

    #[expect(deprecated, reason = "`FilteredResources` will be removed.")]
    pub use crate::ecs::world::{FilteredResources, FilteredResourcesMut};

    #[doc(hidden)]
    #[cfg(feature = "std")]
    pub use crate::ecs::system::ParallelCommands;
}

/// Exports used by derive macros.
#[doc(hidden)]
#[allow(warnings, clippy::all)]
pub mod __macro_exports {
    pub use crate::ecs::query::DebugCheckedUnwrap;
    pub use alloc::format;
    pub use alloc::vec::Vec;
}

// Keep the call itself outside of any closure so ordinary builds only run the work.
macro_rules! ecs_stage {
    ($world:ident, $name:literal, $work:expr $(,)?) => {{
        #[cfg(feature = "ecs-monitor")]
        let start = $world.monitor.as_ref().map(|_| $crate::profiler::now_ns());
        let value = $work;
        #[cfg(feature = "ecs-monitor")]
        if let (Some(capture), Some(start)) = (&mut $world.monitor, start) {
            capture.record($name, start);
        }
        value
    }};
}
pub use self::change_detection::{DetectChanges, DetectChangesMut, Mut, Ref, Tick};
pub use self::component::Component;
pub use self::entity::Entity;
pub use self::hierarchy::{ChildOf, Children as BevyChildren};
pub use self::lifecycle::RemovedComponents;
pub use self::message::{Message, MessageReader, MessageWriter, Messages};
pub use self::prelude::{
    Added, Bundle, Changed, Commands, IntoScheduleConfigs, Or, Query, Res, ResMut, Resource,
    Schedule, With, Without,
};
pub use self::world::World as EcsWorld;
pub(crate) use ecs_stage;

use crate::foundation::{Error, Result};
use std::sync::atomic::{AtomicU64, Ordering};

/// Monotonic runtime instance identifier distinguishing different `World` instances
/// even when they reuse the same logical `WorldId` slot across reloads or PIE resets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorldInstanceId(pub u64);

impl WorldInstanceId {
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(id != 0, "WorldInstanceId counter exhausted");
        Self(id)
    }
}

/// Convenience extension on `EcsWorld` providing fallible entity component operations
/// aligned with `crate::foundation::Result`.
pub trait EcsWorldExt {
    fn contains_entity(&self, entity: Entity) -> bool;
    fn try_insert_component<B: Bundle>(&mut self, entity: Entity, bundle: B) -> Result<()>;
    fn try_remove_component<T: Component>(&mut self, entity: Entity) -> bool;
}

impl EcsWorldExt for EcsWorld {
    fn contains_entity(&self, entity: Entity) -> bool {
        self.get_entity(entity).is_ok()
    }

    fn try_insert_component<B: Bundle>(&mut self, entity: Entity, bundle: B) -> Result<()> {
        let mut e = self
            .get_entity_mut(entity)
            .map_err(|_| Error("stale entity".into()))?;
        e.insert(bundle);
        Ok(())
    }

    fn try_remove_component<T: Component>(&mut self, entity: Entity) -> bool {
        let Ok(mut e) = self.get_entity_mut(entity) else {
            return false;
        };
        let existed = e.contains::<T>();
        e.remove::<T>();
        existed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component, Debug, PartialEq, Eq)]
    struct Counter(u32);

    #[derive(Component, Debug, PartialEq, Eq)]
    struct Flag(bool);

    #[test]
    fn slot_reuse_invalidates_old_entities_and_clears_their_components() {
        let mut world = EcsWorld::new();
        let old = world.spawn((Counter(42), Flag(true))).id();
        world.clear_trackers();
        let slot = world.despawn_no_free(old).unwrap();
        assert_eq!(world.removed::<Counter>().collect::<Vec<_>>(), [old]);

        let new = world.spawn_at(slot, Counter(9)).unwrap().id();
        assert_eq!(old.index(), new.index());
        assert_ne!(old, new);
        assert!(!world.contains_entity(old));
        assert!(world.get::<Flag>(new).is_none());
        assert!(world.try_insert_component(old, Counter(7)).is_err());
        assert!(!world.try_remove_component::<Counter>(old));
        assert_eq!(world.get::<Counter>(new), Some(&Counter(9)));
    }

    #[test]
    fn scheduled_query_after_despawn_updates_only_matching_entities() {
        let mut world = EcsWorld::new();
        let first = world.spawn(Counter(0)).id();
        let middle = world.spawn((Counter(1), Flag(true))).id();
        let last = world.spawn((Counter(2), Flag(true))).id();
        world.despawn(middle);

        let mut schedule = Schedule::default();
        schedule.add_systems(|mut query: Query<&mut Counter, With<Flag>>| {
            for mut value in &mut query {
                value.0 += 1;
            }
        });
        schedule.run(&mut world);
        assert_eq!(world.get::<Counter>(first), Some(&Counter(0)));
        assert_eq!(world.get::<Counter>(last), Some(&Counter(3)));
        assert_eq!(world.query::<(&Counter, &Flag)>().iter(&world).count(), 1);
    }

    #[test]
    fn bevy_ecs_world_change_ticks_and_removals_match_falx_sync_contract() {
        let mut world = EcsWorld::new();
        let a = world.spawn(Counter(10)).id();
        let b = world.spawn((Counter(20), Flag(true))).id();

        let sync0 = world.change_tick();
        world.clear_trackers();

        world.get_mut::<Counter>(b).unwrap().0 = 25;
        let this_run = world.change_tick();
        assert!(
            !world
                .entity(a)
                .get_ref::<Counter>()
                .unwrap()
                .last_changed()
                .is_newer_than(sync0, this_run)
        );
        assert!(
            world
                .entity(b)
                .get_ref::<Counter>()
                .unwrap()
                .last_changed()
                .is_newer_than(sync0, this_run)
        );

        world.clear_trackers();
        assert!(world.try_remove_component::<Counter>(a));
        let removed: Vec<Entity> = world.removed::<Counter>().collect();
        assert_eq!(removed, vec![a]);
    }
}
