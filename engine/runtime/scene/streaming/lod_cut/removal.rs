//! Preserve ownership when an ECS extension removes a component directly.
//! The hooks only transfer outstanding receipts. Normal file teardown has
//! already drained them, and the demand system remains the sole reconciler.
use super::*;
use crate::ecs::{EcsWorld, lifecycle::HookContext, world::DeferredWorld};

#[derive(Default)]
pub(super) struct Detached {
    leases: Vec<AssetLease>,
    owners: Vec<Entity>,
    children: Vec<u32>,
    proxies: Vec<u32>,
}

pub(super) fn lightmap_removed(mut ecs: DeferredWorld, event: HookContext) {
    if let Some(lease) = ecs
        .get_mut::<LightmapLease>(event.entity)
        .and_then(|mut v| v.0.take())
        && let Some(mut work) = ecs.get_resource_mut::<BindingWork>()
    {
        work.retire_lightmap(lease.uid);
        work.detached.leases.push(lease);
    }
}

pub(super) fn fixed_removed(mut ecs: DeferredWorld, event: HookContext) {
    let Some(mut owner) = ecs.get_mut::<EntityAssetLeases>(event.entity) else {
        return;
    };
    if owner.leases.is_empty() {
        return;
    }
    let refs = std::mem::take(&mut owner.leases);
    if let Some(mut work) = ecs.get_resource_mut::<BindingWork>() {
        work.detached.owners.push(event.entity);
        work.detached.leases.extend(refs);
    }
}

pub(super) fn lod_removed(mut ecs: DeferredWorld, event: HookContext) {
    let parent = ecs.get::<HlodMember>(event.entity).map(|m| m.0);
    let proxy = ecs.get::<HlodProxy>(event.entity).map(|m| m.0);
    let Some(mut node) = ecs.get_mut::<LodLeases>(event.entity) else {
        return;
    };
    if node.leased_lods.is_empty() && !node.reported_ready_as_child && !node.reported_ready_as_proxy
    {
        return;
    }
    let parent = parent.filter(|_| std::mem::take(&mut node.reported_ready_as_child));
    let proxy = proxy.filter(|_| std::mem::take(&mut node.reported_ready_as_proxy));
    let tiers = std::mem::take(&mut node.leased_lods);
    if let Some(mut work) = ecs.get_resource_mut::<BindingWork>() {
        work.detached.children.extend(parent);
        work.detached.proxies.extend(proxy);
        work.detached
            .leases
            .extend(tiers.into_iter().flat_map(|(_, v)| v));
    }
}

impl Detached {
    pub(super) fn owners(&mut self) -> impl Iterator<Item = Entity> + '_ {
        self.owners.drain(..)
    }
    pub(super) fn groups_changed(&self) -> bool {
        !self.children.is_empty() || !self.proxies.is_empty()
    }

    pub(super) fn update_groups(&mut self, table: Option<&mut GroupResidencyTable>) {
        if let Some(table) = table {
            for id in self.children.drain(..) {
                if let Some(group) = table.get_mut(id) {
                    group.ready_children = group.ready_children.saturating_sub(1);
                }
            }
            for id in self.proxies.drain(..) {
                if let Some(group) = table.get_mut(id) {
                    group.self_ready = false;
                }
            }
        } else {
            self.children.clear();
            self.proxies.clear();
        }
    }

    pub(super) fn release(&mut self, lifecycle: &mut AssetLifecycleManager) -> usize {
        let count = self.leases.len();
        for lease in self.leases.drain(..) {
            lifecycle.release_lease(lease);
        }
        count
    }
}

/// A scene switch may discard the outgoing World before another demand pass.
pub(crate) fn release_pending(ecs: &mut EcsWorld, lifecycle: &mut AssetLifecycleManager) {
    if let Some(mut work) = ecs.get_resource_mut::<BindingWork>() {
        work.detached.release(lifecycle);
    }
}
