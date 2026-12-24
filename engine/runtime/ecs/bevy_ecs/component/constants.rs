//! Constant components included in every world.

use crate::ecs::bevy_ecs::component::ComponentId;

/// [`ComponentId`] of the [`Add`](crate::ecs::bevy_ecs::lifecycle::Add) component used in lifecycle observers.
pub const ADD: ComponentId = ComponentId::new(0);
/// [`ComponentId`] of the [`Insert`](crate::ecs::bevy_ecs::lifecycle::Insert) component used in lifecycle observers.
pub const INSERT: ComponentId = ComponentId::new(1);
/// [`ComponentId`] of the [`Discard`](crate::ecs::bevy_ecs::lifecycle::Discard) component used in lifecycle observers.
pub const DISCARD: ComponentId = ComponentId::new(2);
/// [`ComponentId`] of the [`Remove`](crate::ecs::bevy_ecs::lifecycle::Remove) component used in lifecycle observers.
pub const REMOVE: ComponentId = ComponentId::new(3);
/// [`ComponentId`] of the [`Despawn`](crate::ecs::bevy_ecs::lifecycle::Despawn) component used in lifecycle observers.
pub const DESPAWN: ComponentId = ComponentId::new(4);
/// [`ComponentId`] of the [`IsResource`](crate::ecs::bevy_ecs::resource::IsResource) component used to mark entities with resources.
pub const IS_RESOURCE: ComponentId = ComponentId::new(5);
/// [`ComponentId`] of the [`ArchetypeCreated`](crate::ecs::bevy_ecs::archetype::ArchetypeCreated) component used as an observer event key.
pub(crate) const ARCHETYPE_CREATED: ComponentId = ComponentId::new(6);
