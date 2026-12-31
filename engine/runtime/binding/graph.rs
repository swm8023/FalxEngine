//! Only structural changes re-resolve declarations. Effective points can move
//! without recompiling a program or changing an installed set of writers.
use super::{
    ActiveBinding, BindingOwner, Resolution, SampleId, TargetRegistry, VolumeBinding, resolve,
};
use crate::{
    ecs::{
        Component, DetectChanges, EcsWorld, Entity, Query, Ref, RemovedComponents, ResMut,
        Resource, Tick,
        prelude::ContiguousRef,
        query::QueryState,
    },
    fileloader::{ecs_asset::PersistentId, uid::AssetUid},
    scene::{
        CellMembership, SoftEntityRef, Volume, VolumeListener, VolumeSamplePoint, World,
        components::registry,
        streaming::{
            ActivityStats, demand,
            volume::{Index, PositionTracker},
        },
    },
    volume::{CompiledTable, VolumeStats},
};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Default, Resource)]
pub(crate) struct Changes(BTreeSet<Entity>);

type BindingChangeQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Ref<'static, VolumeBinding>,
        Option<Ref<'static, PersistentId>>,
        Option<Ref<'static, CellMembership>>,
    ),
>;

pub(crate) fn collect_changes(
    bindings: BindingChangeQuery<'_, '_>,
    mut removed: RemovedComponents<VolumeBinding>,
    mut changes: ResMut<Changes>,
) {
    if let Ok(tables) = bindings.contiguous_iter() {
        for (entities, vb, pid, cell) in tables {
            let (_, vb_ticks) = ContiguousRef::split(vb);
            let vb_changed = vb_ticks.summary_tick_is_changed() != Some(false);
            let pid_ticks = pid.map(|c| ContiguousRef::split(c).1);
            let pid_changed = pid_ticks
                .as_ref()
                .is_some_and(|t| t.summary_tick_is_changed() != Some(false));
            let cell_ticks = cell.map(|c| ContiguousRef::split(c).1);
            let cell_changed = cell_ticks
                .as_ref()
                .is_some_and(|t| t.summary_tick_is_changed() != Some(false));
            if !vb_changed && !pid_changed && !cell_changed {
                continue;
            }
            if vb_changed {
                for (&entity, dirty) in entities.iter().zip(vb_ticks.is_changed_iter()) {
                    if dirty {
                        changes.0.insert(entity);
                    }
                }
            }
            if pid_changed && let Some(ticks) = pid_ticks {
                for (&entity, dirty) in entities.iter().zip(ticks.is_changed_iter()) {
                    if dirty {
                        changes.0.insert(entity);
                    }
                }
            }
            if cell_changed && let Some(ticks) = cell_ticks {
                for (&entity, dirty) in entities.iter().zip(ticks.is_changed_iter()) {
                    if dirty {
                        changes.0.insert(entity);
                    }
                }
            }
        }
    } else {
        for (entity, vb, pid, cell) in &bindings {
            if vb.is_changed()
                || pid.is_some_and(|p| p.is_changed())
                || cell.is_some_and(|c| c.is_changed())
            {
                changes.0.insert(entity);
            }
        }
    }
    changes.0.extend(removed.read());
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Address {
    Path(AssetUid, Vec<u32>),
    // Runtime declarations can belong to a Cell without a PersistentId.
    Local(Entity, u32),
}

#[derive(Default)]
struct Watch {
    owners: BTreeSet<BindingOwner>,
    entity: Option<Entity>,
}

struct Link {
    address: Option<Address>,
    target: Option<Entity>,
    components: u64,
}

#[derive(Default)]
struct Selection {
    dirty: bool,
    active: Vec<(BindingOwner, SampleId)>,
    points: Vec<VolumeSamplePoint>,
    errors: Vec<String>,
    conflicts: usize,
    waiting: usize,
    waiting_components: usize,
    has_dynamic_point: bool,
    has_volume_owner: bool,
}

struct TargetEntry {
    entity: Entity,
    owners: BTreeSet<BindingOwner>,
    available: u64,
    components: u64,
    selection: Selection,
}

impl TargetEntry {
    fn new(entity: Entity) -> Self {
        Self {
            entity,
            owners: BTreeSet::new(),
            available: 0,
            components: 0,
            selection: Selection {
                dirty: true,
                ..Selection::default()
            },
        }
    }

    fn invalidate(&mut self) {
        self.selection.dirty = true;
    }
}

#[derive(Default)]
pub(crate) struct Graph {
    declarations: HashMap<Entity, Vec<Link>>,
    addresses: HashMap<Address, Watch>,
    targets: Vec<TargetEntry>,
    target_index: HashMap<Entity, usize>,
    dirty_targets: HashSet<Entity>,
    points_changed: HashSet<Entity>,
    // Tracks layout_generation (NOT data_revision) so profile-only Cell mounts do not rebind.
    layout_generation: u64,
    // Reconcile dirty-gating state.
    addresses_dirty: bool,
    reconcile_initialized: bool,
    reconcile_mount_rev: u64,
    reconcile_transitions: usize,
    reconcile_root_sources: usize,
    reconcile_entity_count: u32,
    reconcile_tick: Tick,
    persistent_id_query: Option<QueryState<Ref<'static, PersistentId>>>,
    persistent_id_count: usize,
    cached_waiting_addresses: usize,
    // Prepare dirty-gating state.
    prepare_initialized: bool,
    prepare_tick: Tick,
    prepare_mount_rev: u64,
    prepare_transitions: usize,
    prepare_index_rev: u64,
    positions: PositionTracker,
    listener_query: Option<QueryState<Ref<'static, VolumeListener>>>,
    listener_count: usize,
    cached_conflicts: usize,
    cached_waiting: usize,
    cached_errors: Vec<String>,
}

fn column_changed<T: Component>(
    query: &mut QueryState<Ref<'static, T>>,
    ecs: &EcsWorld,
    prev_count: &mut usize,
) -> bool {
    let mut count = 0usize;
    let mut changed = false;
    if let Ok(tables) = query.contiguous_iter(ecs) {
        for col in tables {
            let (values, ticks) = ContiguousRef::split(col);
            count += values.len();
            if !changed && ticks.summary_tick_is_changed() != Some(false) {
                changed = true;
            }
        }
    } else {
        for item in query.iter(ecs) {
            count += 1;
            if !changed && item.is_changed() {
                changed = true;
            }
        }
    }
    let diff = count != *prev_count;
    *prev_count = count;
    changed || diff
}

impl Graph {
    fn target_mut(&mut self, entity: Entity) -> &mut TargetEntry {
        let idx = *self.target_index.entry(entity).or_insert_with(|| {
            let i = self.targets.len();
            self.targets.push(TargetEntry::new(entity));
            i
        });
        &mut self.targets[idx]
    }

    fn target_get(&self, entity: Entity) -> Option<&TargetEntry> {
        self.target_index.get(&entity).map(|&i| &self.targets[i])
    }

    fn target_get_mut(&mut self, entity: Entity) -> Option<&mut TargetEntry> {
        self.target_index
            .get(&entity)
            .copied()
            .map(|i| &mut self.targets[i])
    }

    fn retain_targets(&mut self, mut keep: impl FnMut(&TargetEntry) -> bool) {
        let mut i = 0;
        while i < self.targets.len() {
            if keep(&self.targets[i]) {
                i += 1;
            } else {
                let removed = self.targets.swap_remove(i);
                self.target_index.remove(&removed.entity);
                self.dirty_targets.remove(&removed.entity);
                if i < self.targets.len() {
                    let moved = self.targets[i].entity;
                    self.target_index.insert(moved, i);
                }
            }
        }
    }

    pub fn points_changed(&self) -> &HashSet<Entity> {
        &self.points_changed
    }

    /// Remove all executable routes when a project layout is withdrawn. Keep
    /// address watches so the next valid layout can rebind existing declarations.
    pub(crate) fn retire(&mut self, world: &mut World, targets: &mut TargetRegistry) {
        let entities: Vec<Entity> = self.targets.iter().map(|t| t.entity).collect();
        targets.remove_all(&mut world.ecs, &entities);
        targets.clear_programs();
        self.layout_generation = 0;
        self.prepare_initialized = false;
        self.points_changed.clear();
        self.cached_conflicts = 0;
        self.cached_waiting = 0;
        self.cached_errors.clear();
        for t in &mut self.targets {
            t.invalidate();
            self.dirty_targets.insert(t.entity);
        }
    }

    /// Validate live mappings against a proposed generation before committing
    /// any of its slots. Profile-only reloads keep `layout_generation` and skip in O(1).
    pub fn check_replacement(
        &self,
        world: &World,
        previous: &CompiledTable,
        next: &CompiledTable,
    ) -> crate::foundation::Result<()> {
        if previous.layout_generation() == next.layout_generation() {
            return Ok(());
        }
        for t in &self.targets {
            for (owner, _) in &t.selection.active {
                let Some(d) = world
                    .ecs
                    .get::<VolumeBinding>(owner.entity)
                    .and_then(|b| b.declarations.get(owner.index))
                else {
                    continue;
                };
                if next.group_id(&d.group).is_ok()
                    && let Err(error) = d.mappings(next, registry())
                    && d.mappings(previous, registry()).is_ok()
                {
                    return Err(crate::foundation::Error(format!(
                        "Volume target {:?}, owner {owner:?}, group '{}': {error}",
                        t.entity, d.group
                    )));
                }
            }
        }
        Ok(())
    }

    fn detach(&mut self, e: Entity) {
        let Some(links) = self.declarations.remove(&e) else {
            return;
        };
        for (index, link) in links.into_iter().enumerate() {
            let owner = BindingOwner { entity: e, index };
            if let Some(address) = link.address {
                let watch = self.addresses.get_mut(&address).unwrap();
                watch.owners.remove(&owner);
                if watch.owners.is_empty() {
                    self.addresses.remove(&address);
                }
                self.addresses_dirty = true;
            }
            if let Some(target) = link.target
                && let Some(old) = self.target_get_mut(target)
            {
                old.owners.remove(&owner);
                old.invalidate();
                self.dirty_targets.insert(target);
            }
        }
    }

    fn attach(&mut self, e: Entity, world: &World, targets: &TargetRegistry) {
        let Some(binding) = world.ecs.get::<VolumeBinding>(e) else {
            return;
        };
        let mut links = Vec::with_capacity(binding.declarations.len());
        for (index, d) in binding.declarations.iter().enumerate() {
            let owner = BindingOwner { entity: e, index };
            let address = match &d.target {
                SoftEntityRef::SelfEntity => None,
                SoftEntityRef::Local { source_id } => Some(match world.instance_path(e) {
                    Some(mut path) => {
                        *path.last_mut().unwrap() = *source_id;
                        Address::Path(AssetUid::NIL, path)
                    }
                    None => Address::Local(e, *source_id),
                }),
                SoftEntityRef::InstancePath { root, path } => {
                    Some(Address::Path(*root, path.clone()))
                }
            };
            let target = if let Some(address) = &address {
                self.addresses_dirty = true;
                let watch = self.addresses.entry(address.clone()).or_default();
                watch.owners.insert(owner);
                watch.entity
            } else {
                (d.target == SoftEntityRef::SelfEntity).then_some(e)
            };
            let mut components = 0u64;
            for key in d.accepted.iter().chain(d.rules.iter().map(|r| &r.target)) {
                if d.disabled.contains(key) {
                    continue;
                }
                components |= targets.bit(key.component.as_str());
            }
            if let Some(target) = target {
                let t = self.target_mut(target);
                t.owners.insert(owner);
                t.components |= components;
                t.invalidate();
                self.dirty_targets.insert(target);
            }
            links.push(Link {
                target,
                address,
                components,
            });
        }
        self.declarations.insert(e, links);
    }

    pub fn reconcile(
        &mut self,
        world: &mut World,
        table: &CompiledTable,
        targets: &mut TargetRegistry,
        stats: &mut VolumeStats,
    ) {
        let changes = std::mem::take(&mut world.ecs.resource_mut::<Changes>().0);
        for e in changes {
            self.detach(e);
            self.attach(e, world, targets);
        }

        let this_run = world.ecs.read_change_tick();
        let mount_rev = world.mount_revision();
        let transitions = world
            .ecs
            .get_resource::<ActivityStats>()
            .map_or(0, |s| s.transitions);
        let root_sources = world.source_id_to_entity.len();
        let entity_count = world.ecs.entity_count();
        let pid_query = self
            .persistent_id_query
            .get_or_insert_with(|| world.ecs.query());
        let pid_changed = world
            .ecs
            .last_change_tick_scope(self.reconcile_tick, |ecs| {
                column_changed(pid_query, ecs, &mut self.persistent_id_count)
            });

        let need_addresses = !self.addresses.is_empty()
            && (!self.reconcile_initialized
                || self.addresses_dirty
                || this_run == self.reconcile_tick
                || mount_rev != self.reconcile_mount_rev
                || transitions != self.reconcile_transitions
                || root_sources != self.reconcile_root_sources
                || entity_count != self.reconcile_entity_count
                || pid_changed);

        self.reconcile_initialized = true;
        self.addresses_dirty = false;
        self.reconcile_tick = this_run;
        self.reconcile_mount_rev = mount_rev;
        self.reconcile_transitions = transitions;
        self.reconcile_root_sources = root_sources;
        self.reconcile_entity_count = entity_count;

        if need_addresses {
            let mut waiting = 0usize;
            let mut updates: Vec<(BindingOwner, Option<Entity>, Option<Entity>)> = Vec::new();
            for (address, watch) in &mut self.addresses {
                let entity = match address {
                    Address::Path(root, path)
                        if root.is_nil() || *root == world.root_scene_uid() =>
                    {
                        world.resolve_instance_path(path).filter(|&e| {
                            world.entity_handle(e).is_some() && demand::active(&world.ecs, e)
                        })
                    }
                    Address::Local(e, source_id) => world
                        .entity_handle(*e)
                        .and_then(|h| {
                            world.resolve_soft_entity(
                                h,
                                &SoftEntityRef::Local {
                                    source_id: *source_id,
                                },
                            )
                        })
                        .map(|h| h.entity),
                    _ => None,
                };
                if entity.is_none() {
                    waiting += watch.owners.len();
                }
                if watch.entity == entity {
                    continue;
                }
                for &owner in &watch.owners {
                    updates.push((owner, watch.entity, entity));
                }
                watch.entity = entity;
            }
            self.cached_waiting_addresses = waiting;
            for (owner, _prev_watch, next) in updates {
                let (prev, components) = {
                    let link = &mut self.declarations.get_mut(&owner.entity).unwrap()[owner.index];
                    let prev = link.target;
                    link.target = next;
                    (prev, link.components)
                };
                if let Some(prev) = prev
                    && let Some(t) = self.target_get_mut(prev)
                {
                    t.owners.remove(&owner);
                    t.invalidate();
                    self.dirty_targets.insert(prev);
                }
                if let Some(next) = next {
                    let t = self.target_mut(next);
                    t.owners.insert(owner);
                    t.components |= components;
                    t.invalidate();
                    self.dirty_targets.insert(next);
                }
            }
        } else if self.addresses.is_empty() {
            self.cached_waiting_addresses = 0;
        }
        stats.waiting += self.cached_waiting_addresses;

        let any_dead = self
            .targets
            .iter()
            .any(|t| world.entity_handle(t.entity).is_none());
        if any_dead {
            self.retain_targets(|t| world.entity_handle(t.entity).is_some());
        }

        if self.layout_generation != table.layout_generation() {
            self.layout_generation = table.layout_generation();
            targets.clear_programs();
            for t in &mut self.targets {
                t.invalidate();
                self.dirty_targets.insert(t.entity);
            }
        }
    }

    pub fn point(&self, e: Entity, sample: SampleId) -> Option<VolumeSamplePoint> {
        let target = self.target_get(e)?;
        target.selection.points.get(sample.0 as usize).copied()
    }

    pub fn declaration_point(
        &self,
        target: Entity,
        owner: BindingOwner,
    ) -> Option<VolumeSamplePoint> {
        let t = self.target_get(target)?;
        let i = t
            .selection
            .active
            .binary_search_by_key(&owner, |&(o, _)| o)
            .ok()?;
        let (_, sample) = t.selection.active[i];
        t.selection.points.get(sample.0 as usize).copied()
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_target(
        declarations: &HashMap<Entity, Vec<Link>>,
        t: &mut TargetEntry,
        world: &mut World,
        table: &CompiledTable,
        targets: &mut TargetRegistry,
        index: &Index,
        stats: &mut VolumeStats,
        active: &mut Vec<(BindingOwner, SampleId)>,
        old_points: &mut Vec<VolumeSamplePoint>,
        points_changed: &mut HashSet<Entity>,
    ) {
        let target = t.entity;
        let handle = world.entity_handle(target).unwrap();
        let available = targets.available_mask(&world.ecs, target);
        if t.available != available {
            t.available = available;
            t.invalidate();
        }
        old_points.clear();
        old_points.extend_from_slice(&t.selection.points);
        let state = &mut t.selection;
        state.points.clear();
        state.waiting_components = 0;
        state.has_dynamic_point = false;
        state.has_volume_owner = false;
        active.clear();
        let mut inherited = None;
        for &owner in &t.owners {
            let link = &declarations[&owner.entity][owner.index];
            if link.components == 0 {
                continue;
            }
            if link.components & !available != 0 {
                state.waiting_components += 1;
            }
            if link.components & available == 0 {
                continue;
            }
            let declaration = &world
                .ecs
                .get::<VolumeBinding>(owner.entity)
                .unwrap()
                .declarations[owner.index];
            let Some(holder) = world.entity_handle(owner.entity) else {
                continue;
            };
            if holder != handle && !demand::active(&world.ecs, owner.entity) {
                continue;
            }
            let point = match &declaration.sampling {
                Some(listener) => world.volume_sample_point_for(holder, handle, listener),
                None => *inherited.get_or_insert_with(|| {
                    let default_mode = targets.default_sample_mode(&world.ecs, target);
                    world.volume_listener_point_with(handle, default_mode)
                }),
            };
            let Some(point) = point else {
                continue;
            };
            if point.position.is_some() || point.fallback.is_some() {
                state.has_dynamic_point = true;
            }
            if world.ecs.get::<Volume>(owner.entity).is_some() {
                state.has_volume_owner = true;
                if !index.includes(owner.entity, point, stats) {
                    continue;
                }
            }
            let id = state
                .points
                .iter()
                .position(|p| p.layer_mask == point.layer_mask && p.source == point.source)
                .unwrap_or_else(|| {
                    state.points.push(point);
                    state.points.len() - 1
                });
            active.push((owner, SampleId(id as u64)));
        }
        if *old_points != state.points {
            points_changed.insert(target);
        }
        if state.dirty || state.active != *active {
            state.dirty = false;
            state.active.clone_from(active);
            state.errors.clear();
            state.waiting = 0;
            let bindings = active.iter().filter_map(|&(owner, sample)| {
                let declaration = &world
                    .ecs
                    .get::<VolumeBinding>(owner.entity)
                    .unwrap()
                    .declarations[owner.index];
                if table.group_id(&declaration.group).is_err() {
                    state.waiting += 1;
                    state.errors.push(format!(
                        "{owner:?}: waiting for group {}",
                        declaration.group
                    ));
                    return None;
                }
                Some(ActiveBinding {
                    owner,
                    sample,
                    declaration,
                })
            });
            let resolution = resolve(table, registry(), bindings).unwrap_or_else(|e| {
                state.errors.push(e.0);
                Resolution {
                    fields: Vec::new(),
                    conflicts: Default::default(),
                }
            });
            state.conflicts = resolution.conflicts.len();
            if let Err(e) = resolution.check_conflicts() {
                state.errors.push(format!("{target:?}: {e}"));
            }
            let install_mask = t.components;
            targets.install_mask(
                &mut world.ecs,
                target,
                table,
                &resolution,
                install_mask,
                |result| match result {
                    Ok(true) => stats.rebinds += 1,
                    Err(e) => state.errors.push(format!("{target:?}: {e}")),
                    _ => {}
                },
            );
            points_changed.insert(target);
        }
    }

    pub fn prepare(
        &mut self,
        world: &mut World,
        table: &CompiledTable,
        targets: &mut TargetRegistry,
        index: &Index,
        stats: &mut VolumeStats,
        errors: &mut Vec<String>,
    ) {
        self.points_changed.clear();
        let this_run = world.ecs.read_change_tick();
        let mount_rev = world.mount_revision();
        let transitions = world
            .ecs
            .get_resource::<ActivityStats>()
            .map_or(0, |s| s.transitions);
        let index_rev = index.revision();

        let listener_query = self
            .listener_query
            .get_or_insert_with(|| world.ecs.query());
        let listener_changed = world
            .ecs
            .last_change_tick_scope(self.prepare_tick, |ecs| {
                column_changed(listener_query, ecs, &mut self.listener_count)
            });
        let avail_changed = targets.availability_changed(&mut world.ecs, self.prepare_tick);
        let positions_changed = self.positions.any_changed(&mut world.ecs, self.prepare_tick);

        let structural_dirty = !self.prepare_initialized
            || this_run == self.prepare_tick
            || mount_rev != self.prepare_mount_rev
            || transitions != self.prepare_transitions
            || listener_changed
            || avail_changed;
        let index_changed = index_rev != self.prepare_index_rev;

        self.prepare_initialized = true;
        self.prepare_tick = this_run;
        self.prepare_mount_rev = mount_rev;
        self.prepare_transitions = transitions;
        self.prepare_index_rev = index_rev;

        let has_dirty_targets = !self.dirty_targets.is_empty();
        if structural_dirty || positions_changed || index_changed || has_dirty_targets {
            let mut active = Vec::new();
            let mut old_points = Vec::new();
            for t in &mut self.targets {
                let needs_visit = structural_dirty
                    || t.selection.dirty
                    || (positions_changed && t.selection.has_dynamic_point)
                    || (index_changed && t.selection.has_volume_owner)
                    || self.dirty_targets.contains(&t.entity);
                if needs_visit {
                    Self::refresh_target(
                        &self.declarations,
                        t,
                        world,
                        table,
                        targets,
                        index,
                        stats,
                        &mut active,
                        &mut old_points,
                        &mut self.points_changed,
                    );
                }
            }
            self.dirty_targets.clear();
            self.retain_targets(|t| !t.owners.is_empty());
            self.cached_conflicts = 0;
            self.cached_waiting = 0;
            self.cached_errors.clear();
            for t in &self.targets {
                self.cached_conflicts += t.selection.conflicts;
                self.cached_waiting += t.selection.waiting + t.selection.waiting_components;
                if !t.selection.errors.is_empty() {
                    self.cached_errors.extend_from_slice(&t.selection.errors);
                }
            }
        }

        stats.conflicts += self.cached_conflicts;
        stats.waiting += self.cached_waiting;
        if !self.cached_errors.is_empty() {
            errors.extend_from_slice(&self.cached_errors);
        }
        stats.programs = targets.program_count();
    }
}
