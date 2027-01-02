//! LOD selection is independent of payload readiness. The following system
//! resolves tier references and fixed renderers into requests for actual meshes.
use super::*;
use crate::ecs::{
    DetectChangesMut, Or,
    prelude::{Has, Local},
};

#[derive(crate::ecs::query::QueryData)]
pub(crate) struct Inputs {
    renderer: Option<&'static MeshRenderer>,
    visibility: Option<&'static Visibility>,
    mode: Option<&'static AssetLoadMode>,
    activity: Option<&'static StreamingActivity>,
}

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Removals<'w, 's> {
    renderer: RemovedComponents<'w, 's, MeshRenderer>,
    visibility: RemovedComponents<'w, 's, Visibility>,
    mode: RemovedComponents<'w, 's, AssetLoadMode>,
    activity: RemovedComponents<'w, 's, StreamingActivity>,
    gameplay: RemovedComponents<'w, 's, InstanceMaterialOverrides>,
    skin: RemovedComponents<'w, 's, SkinPose>,
    lod: RemovedComponents<'w, 's, Lod>,
    members: RemovedComponents<'w, 's, HlodMember>,
    proxies: RemovedComponents<'w, 's, HlodProxy>,
    fixed: RemovedComponents<'w, 's, FixedBounds>,
}

type InputTicks = (
    Entity,
    Option<Ref<'static, Lod>>,
    Option<Ref<'static, HlodMember>>,
    Option<Ref<'static, HlodProxy>>,
    Option<Ref<'static, MeshRenderer>>,
    Option<Ref<'static, Visibility>>,
    Option<Ref<'static, AssetLoadMode>>,
    Option<Ref<'static, StreamingActivity>>,
    Option<Ref<'static, InstanceMaterialOverrides>>,
    Option<Ref<'static, SkinPose>>,
);

type Renderables = Or<(With<Lod>, With<MeshRenderer>)>;

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Changes<'w, 's> {
    inputs: Query<'w, 's, InputTicks, Renderables>,
    caches: Query<
        'w,
        's,
        (
            Entity,
            Option<&'static CachedBindings>,
            Option<&'static MeshBinding>,
        ),
        With<Lod>,
    >,
}

impl Changes<'_, '_> {
    fn collect(
        &self,
        changed: &mut filter::ChangedInputs,
        tick: crate::ecs::system::SystemChangeTick,
    ) {
        changed.clear();
        if let Ok(tables) = self.inputs.contiguous_iter() {
            for (
                entities,
                lod,
                member,
                proxy,
                renderer,
                visibility,
                mode,
                activity,
                gameplay,
                skin,
            ) in tables
            {
                let managed = lod.is_some();
                let columns = [
                    lod.map(|c| c.changed_ticks_slice()),
                    member.map(|c| c.changed_ticks_slice()),
                    proxy.map(|c| c.changed_ticks_slice()),
                    renderer.map(|c| c.changed_ticks_slice()),
                    visibility.map(|c| c.changed_ticks_slice()),
                    mode.map(|c| c.changed_ticks_slice()),
                    activity.and_then(|c| {
                        let (_, ticks) = crate::ecs::prelude::ContiguousRef::split(c);
                        (ticks.summary_tick_is_changed() != Some(false)).then(|| ticks.changed())
                    }),
                    gameplay.map(|c| c.changed_ticks_slice()),
                    skin.map(|c| c.changed_ticks_slice()),
                ];
                filter::collect_input_ticks(
                    changed,
                    entities,
                    managed,
                    &columns,
                    tick.last_run(),
                    tick.this_run(),
                );
            }
        } else {
            // A custom sparse disabling filter can make a query non-dense.
            for (
                entity,
                lod,
                member,
                proxy,
                renderer,
                visibility,
                mode,
                activity,
                gameplay,
                skin,
            ) in &self.inputs
            {
                if lod.as_ref().is_some_and(DetectChanges::is_changed)
                    || member.is_some_and(|m| m.is_changed())
                    || proxy.is_some_and(|p| p.is_changed())
                    || renderer.is_some_and(|c| c.is_changed())
                    || visibility.is_some_and(|c| c.is_changed())
                    || mode.is_some_and(|c| c.is_changed())
                    || activity.is_some_and(|c| c.is_changed())
                    || gameplay.is_some_and(|c| c.is_changed())
                    || skin.is_some_and(|c| c.is_changed())
                {
                    changed.insert(entity, lod.is_some());
                }
            }
        }
    }
}

pub(crate) type LodRow<'w> = (
    Entity,
    Ref<'w, Lod>,
    Mut<'w, LodState>,
    Ref<'w, WorldBounds>,
    Option<&'w HlodMember>,
    Option<&'w HlodProxy>,
);

pub(super) struct Decision {
    entity: Entity,
    previous: Option<u8>,
    value: f32,
    entry: u8,
    force: bool,
    range: Option<ranges::Demand>,
}

#[allow(clippy::type_complexity)]
pub(crate) fn update_world_bounds(
    descriptors: Option<Res<MeshDescriptors>>,
    placements: Query<(&WorldTransform, &FixedModels), crate::ecs::Changed<WorldTransform>>,
    mut fixed: Query<(&FixedPlacement, &mut WorldBounds), With<FixedBounds>>,
    mut moving: Query<
        (&WorldTransform, Option<&MeshRenderer>, &mut WorldBounds),
        (
            With<Lod>,
            Without<FixedBounds>,
            Or<(
                crate::ecs::Changed<WorldTransform>,
                crate::ecs::Changed<MeshRenderer>,
                crate::ecs::Added<Lod>,
            )>,
        ),
    >,
) {
    for (placement, models) in &placements {
        for &entity in &models.0 {
            let Ok((source, mut bounds)) = fixed.get_mut(entity) else {
                continue;
            };
            bounds.set_if_neq(WorldBounds::placed(
                placement.model * *source.offset,
                source.local.center.to_array(),
                source.local.radius,
            ));
        }
    }
    for (transform, renderer, mut bounds) in &mut moving {
        let definition = renderer.and_then(|r| descriptors.as_ref()?.get(r.handle()));
        let next = match definition {
            Some(definition) => WorldBounds::from_model(transform.model, definition),
            // Procedural HLOD nodes without a model supply their own radius.
            None => WorldBounds {
                center: transform.model.translation,
                ..*bounds
            },
        };
        bounds.set_if_neq(next);
    }
}

#[inline]
fn invalidation(
    work: &BindingWork,
    cache: Option<&CachedBindings>,
    binding: Option<&MeshBinding>,
) -> Option<Invalidation> {
    let changes = &work.changed_assets;
    if changes.is_empty() {
        return None;
    }
    if work.only_mesh_changes && cache.is_some_and(|c| !c.meshes.intersects(&work.mesh_changes)) {
        return None;
    }
    exact_invalidation(work, cache, binding)
}

fn exact_invalidation(
    work: &BindingWork,
    cache: Option<&CachedBindings>,
    binding: Option<&MeshBinding>,
) -> Option<Invalidation> {
    let changes = &work.changed_assets;
    // Most moving frames deliver geometry only. A graph has at most one
    // mesh key. Avoid chasing the full palette and texture list in that case.
    let graph_change = |graph: &PreparedMesh| {
        if work.only_mesh_changes {
            return changes.get(&(graph.mesh, ResourceKind::Mesh)).copied();
        }
        let mut change = None;
        for key in &graph.assets {
            match changes.get(key) {
                Some(Invalidation::Payload) => return Some(Invalidation::Payload),
                Some(Invalidation::Ready) => change = Some(Invalidation::Ready),
                None => {}
            }
        }
        change
    };
    let bound = binding.and_then(|b| b.0.as_ref());
    let mut covered = false;
    let mut reason = None;
    if let Some(cache) = cache {
        for (_, graph) in &cache.tiers {
            match graph_change(graph) {
                Some(Invalidation::Payload) => return Some(Invalidation::Payload),
                Some(Invalidation::Ready) => reason = Some(Invalidation::Ready),
                None => {}
            }
            covered |= bound.is_some_and(|p| Arc::ptr_eq(p, graph));
        }
    }
    // The outgoing palette can be evicted while a replacement is pending.
    if !covered && bound.is_some_and(|p| graph_change(p).is_some()) {
        return Some(Invalidation::Ready);
    }
    reason
}

fn gates(input: &InputsItem<'_, '_>, views: RenderViewLayers) -> (bool, bool, AssetLoadMode) {
    let active = input.activity.is_none_or(StreamingActivity::is_active);
    let display = active
        && input.visibility.as_ref().is_none_or(|v| v.0)
        && input.renderer.map_or_else(
            || views.draws(DEFAULT_RENDER_LAYER_MASK, true),
            |r| views.draws(r.render_layer_mask, r.cast_shadow()),
        );
    let mode = input.mode.copied().unwrap_or_default();
    (active, display, mode)
}

// When the sources and groups are stable, a whole table can stay cold.
// A moving transform, an edit or a prior commit can all invalidate a row.
// The optional mesh filter is conservative, including outgoing bindings.
fn collect_stationary(
    nodes: &Query<LodRow<'static>>,
    work: &BindingWork,
    candidates: &mut Vec<Entity>,
    count: usize,
) -> bool {
    candidates.clear();
    let Ok(tables) = nodes.contiguous_iter() else {
        return false;
    };
    let limit = (count / 8).max(64);
    for (entities, lods, states, bounds, _, _) in tables {
        let last = lods.last_run_tick();
        let this = lods.this_run_tick();
        let columns = [
            lods.changed_ticks_slice(),
            states.changed_ticks_slice(),
            bounds.changed_ticks_slice(),
        ];
        for start in (0..entities.len()).step_by(64) {
            let end = (start + 64).min(entities.len());
            if work.changed_inputs.lod.is_empty()
                && work.invalidated.is_empty()
                && !columns
                    .iter()
                    .any(|col| filter::any_changed(&col[start..end], last, this))
            {
                continue;
            }
            for i in start..end {
                if columns.iter().any(|col| col[i].is_newer_than(last, this))
                    || (!work.changed_inputs.lod.is_empty()
                        && work.changed_inputs.contains(entities[i]))
                    || (!work.invalidated.is_empty() && work.invalidated.contains_key(&entities[i]))
                {
                    candidates.push(entities[i]);
                    if candidates.len() > limit {
                        return false;
                    }
                }
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn prepare_lod(
    tick: crate::ecs::system::SystemChangeTick,
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    store: Res<AssetStore>,
    lifecycle: Res<AssetLifecycleManager>,
    sources: Res<StreamingSources>,
    view: Option<Res<FrameView>>,
    cameras: Query<&Camera>,
    layers: Option<Res<RenderViewLayers>>,
    state: Option<Res<WorldStreamingState>>,
    groups: Option<Res<GroupResidencyTable>>,
    mut removed: Removals,
    live: Query<Has<Lod>>,
    changes: Changes,
    inputs: Query<Inputs>,
    mut nodes: Query<(
        Entity,
        Ref<Lod>,
        &mut LodState,
        Option<Ref<HlodMember>>,
        Option<Ref<HlodProxy>>,
    )>,
) {
    let work = &mut *work;
    let stats = &mut *stats;
    // Retire weak slots after replacement as well as despawn. A long-lived
    // entity can change its outfit indefinitely without removing a component.
    let replaced = stats.materials_rebuilt != 0 || stats.leases_released != 0;
    *stats = BindingStats::default();
    work.jobs.clear();
    work.targets.begin();
    work.removed.clear();
    // A new index is built from live entities each tick. Even if an entity
    // slot gets recycled between systems it can only cause an extra refresh.
    changes.collect(&mut work.changed_inputs, tick);
    // Changed<T> alone cannot detect the removal of an override or gate.
    let mut had_removals = false;
    let mut record_removal = |e| {
        had_removals = true;
        if let Ok(lod) = live.get(e) {
            work.removed.insert(e);
            work.changed_inputs.insert(e, lod);
        }
    };
    removed.renderer.read().for_each(&mut record_removal);
    removed.visibility.read().for_each(&mut record_removal);
    removed.mode.read().for_each(&mut record_removal);
    removed.activity.read().for_each(&mut record_removal);
    removed.gameplay.read().for_each(&mut record_removal);
    removed.skin.read().for_each(&mut record_removal);
    for entity in removed
        .members
        .read()
        .chain(removed.proxies.read())
        .chain(removed.fixed.read())
    {
        work.members.remove(entity);
        record_removal(entity);
    }
    for entity in removed.lod.read() {
        work.members.remove(entity);
        record_removal(entity);
    }
    work.detached.owners().for_each(&mut record_removal);
    // Coalesce retirement during streaming bursts, and sweep the remaining
    // weak keys once the queue settles. No strong asset ownership is extended.
    if had_removals || replaced {
        work.retirements += 1;
    }
    if work.retirements >= 16 || (work.retirements != 0 && !had_removals && !replaced) {
        work.retirements = 0;
        work.graphs.retain(|_, (v, _, _)| v.strong_count() != 0);
    }
    let state = state.as_deref();
    let views = layers.as_deref().copied().unwrap_or_default();
    work.changed_assets.clear();
    let old_store = work.generations.store;
    let complete = store.binding_changes(&mut work.generations, |uid, kind| {
        // Texture delivery may advance CPU residency but never changes slots.
        let reason = if kind == ResourceKind::Texture {
            Invalidation::Ready
        } else {
            Invalidation::Payload
        };
        work.changed_assets.insert((uid, kind), reason);
    });
    work.refresh = work.views != views || !complete;
    if old_store != work.generations.store {
        work.graphs.clear();
    }
    let readiness = lifecycle.readiness_revision();
    if work.readiness != readiness {
        if let Some(changes) = lifecycle.changes_since(work.readiness) {
            for key in changes {
                if matches!(
                    key.1,
                    ResourceKind::Mesh | ResourceKind::Material | ResourceKind::Texture
                ) {
                    work.changed_assets
                        .entry(key)
                        .or_insert(Invalidation::Ready);
                }
            }
        } else {
            work.refresh = true;
        }
    }
    work.views = views;
    work.only_mesh_changes = work
        .changed_assets
        .keys()
        .all(|key| key.1 == ResourceKind::Mesh);
    if work.only_mesh_changes && !work.changed_assets.is_empty() {
        work.mesh_changes
            .reset(work.changed_assets.keys().map(|k| k.0));
    }
    stats.full_refresh = work.refresh;
    work.readiness = readiness;
    let tan_half_fov = view
        .as_deref()
        .map_or(work.camera, |v| v.camera)
        .and_then(|entity| cameras.get(entity).ok())
        .map_or((std::f32::consts::FRAC_PI_4 * 0.5).tan(), |cam| {
            (cam.pose.fov_y * 0.5).tan().max(0.05)
        });
    let scale = state.map_or(1., |s| s.global_radius_scale.max(0.01));
    let incoming = || sources.0.iter().map(|&(p, s)| (p, s * scale));
    let source_presence_changed = work.sources.is_empty() != sources.0.is_empty();
    let projection_changed = work.tan_half_fov != tan_half_fov;
    let camera_changed = projection_changed || !work.sources.iter().copied().eq(incoming());
    if camera_changed {
        work.sources.clear();
        work.sources.extend(incoming());
        work.tan_half_fov = tan_half_fov;
    }

    let has_groups = groups.as_ref().is_some_and(|g| !g.states.is_empty());
    let handoff_changed = work.has_groups != has_groups
        || work.detached.groups_changed()
        || (has_groups && groups.as_ref().is_some_and(DetectChanges::is_changed));
    work.groups_dirty = handoff_changed || (has_groups && (camera_changed || work.refresh));
    work.has_groups = has_groups;
    work.camera_changed = camera_changed;
    work.reset_windows = projection_changed || source_presence_changed;
    work.invalidated.clear();
    if !work.refresh && !work.changed_assets.is_empty() {
        for (entity, cache, binding) in &changes.caches {
            if let Some(change) = invalidation(work, cache, binding) {
                work.invalidated.insert(entity, change);
            }
        }
    }
    // Only changed gates need to read render data, even on moving frames.
    let (mut all, mut dirty) = if work.refresh {
        (Some(nodes.iter_mut()), None)
    } else {
        (
            None,
            Some(nodes.iter_many_mut(&work.changed_inputs.lod).matched()),
        )
    };
    while let Some((entity, lod, mut state_row, member, proxy)) = if let Some(all) = &mut all {
        all.next()
    } else {
        dirty.as_mut().unwrap().fetch_next()
    } {
        let membership = member.as_ref().is_some_and(DetectChanges::is_changed)
            || proxy.as_ref().is_some_and(DetectChanges::is_changed)
            || work.removed.contains(&entity);
        if membership || lod.is_added() {
            if !lod.is_added() {
                work.members.remove(entity);
            }
            work.members
                .add(entity, member.map(|m| m.0), proxy.map(|m| m.0));
            work.groups_dirty |= has_groups;
        }
        let Ok(input) = inputs.get(entity) else {
            continue;
        };
        let (active, visible, mode) = gates(&input, views);
        state_row.gates(
            visible,
            (active && (visible || mode == AssetLoadMode::AlwaysResident)).then_some(mode),
        );
    }
    work.members.finish();
}

/// The hot query contains only spatial values, numeric parameters and group IDs.
/// On a distance-window hit no rule, descriptor, lease or binding is fetched.
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_lod(
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    groups: Option<Res<GroupResidencyTable>>,
    rules: Res<rules::LodRuleTable>,
    mut nodes: Query<LodRow<'static>>,
    mut candidates: Local<Vec<Entity>>,
    mut inputs: ranges::Inputs,
    mut segments: Local<ranges::DemandRanges>,
) {
    let work = &mut *work;
    work.decisions.clear();
    let group_inputs_changed = work.groups_dirty;
    stats.lod_scanned = nodes.count();
    let range_filter = segments.update(
        &mut inputs,
        &nodes,
        &rules,
        work,
        &mut stats,
        &mut candidates,
    );
    let sparse = range_filter.unwrap_or_else(|| {
        !work.camera_changed
            && !group_inputs_changed
            && !work.refresh
            && collect_stationary(&nodes, work, &mut candidates, stats.lod_scanned)
    });
    stats.lod_visited = if sparse {
        candidates.len()
    } else {
        stats.lod_scanned
    };
    let (mut all, mut dirty) = if sparse {
        (None, Some(nodes.iter_many_mut(&*candidates).matched()))
    } else {
        (Some(nodes.iter_mut()), None)
    };
    let mut last_parent = None;
    while let Some((entity, lod, mut state, bounds, member, proxy)) = if let Some(all) = &mut all {
        all.next()
    } else {
        dirty.as_mut().unwrap().fetch_next()
    } {
        if let Some(range) = segments.get(entity) {
            let previous = state.target_lod();
            let target = range.anchor.filter(|_| state.demand().is_some());
            if previous != target {
                state.set_target(target);
            }
            if state.prefetch().is_some() {
                state.set_prefetch(None);
            }
            work.decisions.push(Decision {
                entity,
                previous,
                value: 0.,
                entry: rules.get(lod.index).unwrap().entry,
                force: false,
                range: Some(range.clone()),
            });
            continue;
        }
        let grouped = member.is_some() || proxy.is_some();
        let changed = range_filter == Some(false)
            || work.refresh
            || lod.is_changed()
            || state.is_changed()
            || (!work.changed_inputs.lod.is_empty() && work.changed_inputs.contains(entity))
            || (!work.invalidated.is_empty() && work.invalidated.contains_key(&entity));
        if !changed
            && !work.camera_changed
            && !bounds.is_changed()
            && !(grouped && group_inputs_changed)
        {
            continue;
        }
        work.groups_dirty |= grouped;
        let force = member.is_some_and(|m| {
            if let Some((id, force)) = last_parent
                && id == m.0
            {
                return force;
            }
            let force = groups
                .as_ref()
                .and_then(|t| t.get(m.0))
                .is_some_and(|g| g.is_split || g.manual_pin_count > 0);
            last_parent = Some((m.0, force));
            force
        });
        let distance = compute_metric_value(
            LodMetric::Distance,
            &work.sources,
            work.tan_half_fov,
            bounds.center,
            bounds.radius,
        );
        let d = distance / lod.scale;
        let (mut value, mut outside) = (d * d, distance > lod.max_range);
        if !changed && !work.reset_windows && state.hit(value, outside, force) {
            stats.lod_reused += 1;
            continue;
        }
        let rule = if lod.registered() {
            let Some(rule) = rules.get(lod.index) else {
                continue;
            };
            stats.lod_rule_reads += 1;
            rule
        } else {
            rules::LodRule::single()
        };
        if rule.metric == LodMetric::ScreenSize {
            value = bounds.radius.max(0.01) / (distance.max(0.001) * work.tan_half_fov);
            outside = false;
        }
        stats.lod_selected += 1;
        // Refreshing private comparison bounds alone is not an ECS state change.
        state
            .bypass_change_detection()
            .record_rule(rule, value, outside, force, proxy.is_some());
        let previous = state.target_lod();
        let intent = rule.select(value, outside, state.active_lod(), force);
        let request = state
            .demand()
            .is_some_and(|mode| mode == AssetLoadMode::AlwaysResident || !work.sources.is_empty());
        let target = intent.target.filter(|_| request).map(|i| i as u8);
        let prefetch = intent
            .prefetch
            .filter(|_| request && state.demand() != Some(AssetLoadMode::OnDemand))
            .map(|i| i as u8);
        stats.lod_switches +=
            usize::from(previous != target && previous.is_some() && target.is_some());
        if previous != target {
            state.set_target(target);
        }
        if state.prefetch() != prefetch {
            state.set_prefetch(prefetch);
        }
        work.decisions.push(Decision {
            entity,
            previous,
            value,
            entry: rule.entry,
            force,
            range: None,
        });
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn queue_lod_demand(
    mut work: ResMut<BindingWork>,
    groups: Option<Res<GroupResidencyTable>>,
    lifecycle: Res<AssetLifecycleManager>,
    descriptors: Option<Res<MeshDescriptors>>,
    nodes: Query<(
        &LodState,
        Option<&MeshRenderer>,
        &LodLeases,
        Option<&HlodMember>,
        Option<&HlodProxy>,
        Option<&CachedBindings>,
    )>,
) {
    let work = &mut *work;
    let group = |id| groups.as_ref().and_then(|t| t.get(id));
    for Decision {
        entity,
        previous,
        value,
        entry,
        force,
        range,
    } in work.decisions.drain(..)
    {
        let Ok((state, renderer, leases, member, rep, cache)) = nodes.get(entity) else {
            continue;
        };
        let inputs_dirty = work.refresh || work.changed_inputs.contains(entity);
        let change = if inputs_dirty {
            Some(Invalidation::Payload)
        } else {
            work.invalidated.get(&entity).copied()
        };
        let target = state.target_lod();
        let prefetch = state.prefetch();
        let retarget = target != previous;
        let visible = state.visible();
        let resident = state.demand() == Some(AssetLoadMode::AlwaysResident);
        let manual = state.demand() == Some(AssetLoadMode::OnDemand) && !work.sources.is_empty();
        let proxy = rep.and_then(|p| group(p.0));
        let reload = proxy.is_some_and(|g| {
            g.wants_proxy_reload
                || (g.is_split
                    && g.intent(compute_metric_value(
                        g.metric,
                        &work.sources,
                        work.tan_half_fov,
                        g.center,
                        g.radius,
                    ))
                    .need_proxy)
        });
        let safety = force || ((member.is_some() || rep.is_some()) && target.is_some());
        let mut desired = SmallVec::<[(u8, u8); 4]>::new();
        if resident
            || (state.demand() == Some(AssetLoadMode::Auto)
                && (!work.sources.is_empty() || range.as_ref().is_some_and(|r| r.anchor.is_some())))
        {
            // The renderer may have selected any ready tier last frame.
            // While a requested tier waits, retain the entire previous ready set.
            if let Some(range) = range.as_ref().filter(|_| target.is_some()) {
                let ready = |i: u8| {
                    cache
                        .and_then(|c| c.tiers.iter().find(|(level, _)| *level == i))
                        .is_some_and(|(_, g)| g.ready(&lifecycle))
                };
                for &i in range.tiers.iter() {
                    desired.push((
                        i,
                        if i == entry {
                            PRIORITY_HIGH
                        } else {
                            PRIORITY_NORMAL
                        },
                    ));
                }
                // A newly mounted static range has no outgoing binding to keep.
                // A sibling may already be resident (e.g. shared with another
                // cell) even when both the anchor and entry are still absent.
                // Do not request missing geometries outside the demand interval.
                // The normal graph readiness check still owns material validity.
                if state.active_lod().is_none()
                    && !range.tiers.iter().any(|&i| ready(i))
                    && let (Some(table), Some(renderer)) = (descriptors.as_deref(), renderer)
                    && !table.geometry_only(renderer.handle())
                    && let Some(model) = table.get(renderer.handle())
                {
                    for (tier, level) in model.levels.iter().enumerate() {
                        let Ok(i) = u8::try_from(tier) else { break };
                        if !range.tiers.contains(&i)
                            && lifecycle.is_gpu_ready(level.geometry, ResourceKind::Mesh)
                            && !ready(i)
                        {
                            desired.push((i, PRIORITY_LOW));
                        }
                    }
                }
                if range.tiers.iter().any(|&i| !ready(i))
                    && let Some(cache) = cache
                {
                    for (i, g) in &cache.tiers {
                        if !range.tiers.contains(i) && g.ready(&lifecycle) {
                            desired.push((*i, PRIORITY_LOW));
                        }
                    }
                }
            }
            for tier in [target, prefetch, (safety || reload).then_some(entry)]
                .into_iter()
                .flatten()
            {
                if desired.iter().any(|p| p.0 == tier) {
                    continue;
                }
                let prio = if tier == entry && reload {
                    PRIORITY_CRITICAL
                } else if (tier == entry && (safety || prefetch != Some(tier)))
                    || rep.is_some()
                    || resident
                {
                    PRIORITY_HIGH
                } else if prefetch == Some(tier) {
                    PRIORITY_LOW
                } else {
                    PRIORITY_NORMAL
                };
                desired.push((tier, prio));
            }
            desired.sort_unstable_by_key(|v| v.0);
        } else if manual && let Some(idx) = target {
            desired.push((idx, PRIORITY_NORMAL));
        }
        let same_tiers = cache
            .map_or(&[][..], |c| c.tiers.as_slice())
            .iter()
            .map(|v| v.0)
            .eq(desired.iter().map(|v| v.0));
        if change.is_none()
            && !retarget
            && same_tiers
            && !reload
            && !proxy.is_some_and(|g| g.self_ready != leases.reported_ready_as_proxy)
        {
            continue;
        }
        if retarget {
            work.targets.before(leases, previous);
        }
        let tiers = if same_tiers && change != Some(Invalidation::Payload) {
            cache.map(|c| c.tiers.clone()).unwrap_or_default()
        } else {
            PreparedTiers::new()
        };
        work.jobs.push(Job {
            entity,
            entry,
            retargeted: retarget,
            visible,
            manual,
            reuse_tiers: if change != Some(Invalidation::Payload) {
                TierReuse::All
            } else if !inputs_dirty && work.only_mesh_changes && desired.len() > 1 {
                TierReuse::UnchangedMeshes
            } else {
                TierReuse::None
            },
            forced_entry: force && target.is_some(),
            metric: value,
            desired,
            meshes: SmallVec::new(),
            tiers,
            checked: None,
        });
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn mesh_demand(
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    descriptors: Option<Res<MeshDescriptors>>,
    nodes: Query<&MeshRenderer, With<Lod>>,
    inputs: Query<Inputs>,
    fixed: Query<
        (Entity, Option<&CachedBindings>, Option<&MeshBinding>),
        (With<MeshRenderer>, Without<Lod>),
    >,
) {
    let work = &mut *work;
    let stats = &mut *stats;
    let geometry = |renderer: &MeshRenderer, tier: u8| {
        descriptors
            .as_deref()
            .and_then(|d| {
                let handle = renderer.handle();
                let model = d.get(handle)?;
                model.levels.get(if d.geometry_only(handle) {
                    0
                } else {
                    tier as usize
                })
            })
            .map_or(AssetUid::NIL, |level| level.geometry)
    };
    for job in &mut work.jobs {
        if !job.tiers.is_empty() || job.desired.is_empty() {
            continue;
        }
        let Ok(renderer) = nodes.get(job.entity) else {
            continue;
        };
        stats.mesh_scanned += 1;
        for &(tier, _) in &job.desired {
            job.meshes.push(geometry(renderer, tier));
        }
    }
    let any_fixed_edits = !work.changed_inputs.fixed.is_empty();
    let sparse = !work.refresh && work.changed_assets.is_empty();
    if sparse && !any_fixed_edits {
        stats.mesh_changed = work.jobs.len();
        return;
    }
    let mut all = fixed.iter();
    let mut edited = fixed.iter_many(&work.changed_inputs.fixed).matched();
    while let Some((entity, cache, binding)) = if sparse { edited.next() } else { all.next() } {
        stats.mesh_scanned += 1;
        let dirty =
            sparse || work.refresh || (any_fixed_edits && work.changed_inputs.contains(entity));
        let tiers = if dirty {
            PreparedTiers::new()
        } else {
            match invalidation(work, cache, binding) {
                None => continue,
                Some(Invalidation::Ready) => cache.map(|c| c.tiers.clone()).unwrap_or_default(),
                Some(Invalidation::Payload) => PreparedTiers::new(),
            }
        };
        let Ok(input) = inputs.get(entity) else {
            continue;
        };
        let (active, visible, mode) = gates(&input, work.views);
        let mut desired = SmallVec::<[(u8, u8); 4]>::new();
        let mut meshes = SmallVec::new();
        if active && (visible || mode == AssetLoadMode::AlwaysResident) {
            let priority = if mode == AssetLoadMode::AlwaysResident {
                PRIORITY_HIGH
            } else {
                PRIORITY_NORMAL
            };
            desired.push((0, priority));
            if tiers.is_empty() {
                meshes.push(geometry(input.renderer.unwrap(), 0));
            }
        }
        work.jobs.push(Job {
            entity,
            entry: 0,
            retargeted: false,
            visible,
            manual: mode == AssetLoadMode::OnDemand,
            reuse_tiers: TierReuse::None,
            forced_entry: false,
            metric: 0.,
            desired,
            meshes,
            tiers,
            checked: None,
        });
    }
    stats.mesh_changed = work.jobs.len();
}
