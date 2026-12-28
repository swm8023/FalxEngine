//! LOD selection is independent of payload readiness. The following system
//! resolves tier references and fixed renderers into requests for actual meshes.
use super::*;
use crate::ecs::{
    Or,
    prelude::{Has, Local},
};

#[derive(crate::ecs::query::QueryData)]
pub(crate) struct Inputs {
    renderer: Option<&'static MeshRenderer>,
    compact: Option<&'static crate::scene::CompactMeshRenderer>,
    visibility: Option<&'static Visibility>,
    mode: Option<&'static AssetLoadMode>,
    level: Option<&'static LevelActivity>,
    source: Option<&'static SourceActivity>,
    layers: Option<&'static DataLayerMembership>,
}

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Removals<'w, 's> {
    compact: RemovedComponents<'w, 's, CompactMeshRenderer>,
    extras: RemovedComponents<'w, 's, MeshExtras>,
    renderer: RemovedComponents<'w, 's, MeshRenderer>,
    visibility: RemovedComponents<'w, 's, Visibility>,
    mode: RemovedComponents<'w, 's, AssetLoadMode>,
    level: RemovedComponents<'w, 's, LevelActivity>,
    source: RemovedComponents<'w, 's, SourceActivity>,
    layers: RemovedComponents<'w, 's, DataLayerMembership>,
    gameplay: RemovedComponents<'w, 's, InstanceMaterialOverrides>,
    authored: RemovedComponents<'w, 's, AuthoredMaterialOverrides>,
    skin: RemovedComponents<'w, 's, SkinPose>,
    lod: RemovedComponents<'w, 's, LodCutNode>,
}

type InputTicks = (
    Entity,
    Has<LodCutNode>,
    Option<Ref<'static, MeshRenderer>>,
    Option<Ref<'static, CompactMeshRenderer>>,
    Option<Ref<'static, MeshExtras>>,
    Option<Ref<'static, Visibility>>,
    Option<Ref<'static, AssetLoadMode>>,
    Option<Ref<'static, LevelActivity>>,
    Option<Ref<'static, SourceActivity>>,
    Option<Ref<'static, DataLayerMembership>>,
    Option<Ref<'static, InstanceMaterialOverrides>>,
    Option<Ref<'static, AuthoredMaterialOverrides>>,
    Option<Ref<'static, SkinPose>>,
);

type Renderables = Or<(
    With<LodCutNode>,
    With<MeshRenderer>,
    With<CompactMeshRenderer>,
)>;

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Changes<'w, 's> {
    rules: Option<Res<'w, rules::LodRuleTable>>,
    inputs: Query<'w, 's, InputTicks, Renderables>,
    candidates: Local<'s, Vec<Entity>>,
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
                renderer,
                compact,
                extras,
                visibility,
                mode,
                level,
                source,
                layers,
                gameplay,
                authored,
                skin,
            ) in tables
            {
                let columns = [
                    compact.map(|c| c.changed_ticks_slice()),
                    extras.map(|c| c.changed_ticks_slice()),
                    renderer.map(|c| c.changed_ticks_slice()),
                    visibility.map(|c| c.changed_ticks_slice()),
                    mode.map(|c| c.changed_ticks_slice()),
                    level.map(|c| c.changed_ticks_slice()),
                    source.map(|c| c.changed_ticks_slice()),
                    layers.map(|c| c.changed_ticks_slice()),
                    gameplay.map(|c| c.changed_ticks_slice()),
                    authored.map(|c| c.changed_ticks_slice()),
                    skin.map(|c| c.changed_ticks_slice()),
                ];
                filter::collect_input_ticks(
                    changed,
                    entities,
                    lod,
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
                renderer,
                compact,
                extras,
                visibility,
                mode,
                level,
                source,
                layers,
                gameplay,
                authored,
                skin,
            ) in &self.inputs
            {
                if compact.is_some_and(|c| c.is_changed())
                    || extras.is_some_and(|c| c.is_changed())
                    || renderer.is_some_and(|c| c.is_changed())
                    || visibility.is_some_and(|c| c.is_changed())
                    || mode.is_some_and(|c| c.is_changed())
                    || level.is_some_and(|c| c.is_changed())
                    || source.is_some_and(|c| c.is_changed())
                    || layers.is_some_and(|c| c.is_changed())
                    || gameplay.is_some_and(|c| c.is_changed())
                    || authored.is_some_and(|c| c.is_changed())
                    || skin.is_some_and(|c| c.is_changed())
                {
                    changed.insert(entity, lod);
                }
            }
        }
    }
}

pub(crate) type LodRow<'w> = (
    Entity,
    Mut<'w, LodCutNode>,
    Mut<'w, LodWindow>,
    Ref<'w, rules::EffectiveLod>,
    Option<Ref<'w, WorldTransform>>,
    Option<&'w CachedBindings>,
    Option<&'w MeshBinding>,
);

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

fn gates(
    input: &InputsItem<'_, '_>,
    views: RenderViewLayers,
    state: Option<&WorldStreamingState>,
) -> (bool, bool, AssetLoadMode) {
    let active = input.level.as_ref().is_none_or(|a| a.0)
        && input.source.as_ref().is_none_or(|a| a.0)
        && input
            .layers
            .as_ref()
            .is_none_or(|m| state.is_none_or(|s| s.layers_match_active(&m.layer_ids)));
    let display = active
        && input.visibility.as_ref().is_none_or(|v| v.0)
        && input.renderer.as_ref().map_or_else(
            || {
                input.compact.map_or_else(
                    || views.draws(DEFAULT_RENDER_LAYER_MASK, true),
                    |mr| views.draws(mr.render_layer_mask, mr.cast_shadow()),
                )
            },
            |mr| views.draws(mr.render_layer_mask, mr.cast_shadow),
        );
    let mode = input.mode.copied().unwrap_or_default();
    (active, display, mode)
}

fn share_tiers(pool: &mut HashMap<u64, Weak<[LodTierRef]>>, node: &mut Mut<'_, LodCutNode>) {
    let mut key = FixedHasher.build_hasher();
    for t in node.tiers.iter() {
        t.mesh.hash(&mut key);
        t.materials.hash(&mut key);
        t.use_renderer_mesh.hash(&mut key);
        t.use_renderer_materials.hash(&mut key);
        t.enter_threshold.to_bits().hash(&mut key);
        t.exit_threshold.to_bits().hash(&mut key);
        t.preload_margin.to_bits().hash(&mut key);
    }
    let key = key.finish();
    if let Some(existing) = pool.get(&key).and_then(Weak::upgrade)
        && existing == node.tiers
    {
        if !Arc::ptr_eq(&existing, &node.tiers) {
            node.tiers = existing;
        }
    } else {
        pool.insert(key, Arc::downgrade(&node.tiers));
    }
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
    let assets = !work.changed_assets.is_empty();
    // A bulk edit or upload can invalidate most of a table. Bound scratch
    // space and switch back to sequential access for that case.
    let limit = (count / 8).max(64);
    for (entities, lods, _, rules, transforms, caches, bindings) in tables {
        let last = lods.last_run_tick();
        let this = lods.this_run_tick();
        let edits = lods.changed_ticks_slice();
        let resolved = rules.changed_ticks_slice();
        let motion = transforms.map(|t| t.changed_ticks_slice());
        let check_assets = assets && (caches.is_some() || bindings.is_some());
        for start in (0..entities.len()).step_by(64) {
            let end = (start + 64).min(entities.len());
            if !work.changed_inputs.lod
                && !check_assets
                && !filter::any_changed(&edits[start..end], last, this)
                && !filter::any_changed(&resolved[start..end], last, this)
                && !motion.is_some_and(|m| filter::any_changed(&m[start..end], last, this))
            {
                continue;
            }
            for i in start..end {
                if edits[i].is_newer_than(last, this)
                    || resolved[i].is_newer_than(last, this)
                    || motion.is_some_and(|m| m[i].is_newer_than(last, this))
                    || (work.changed_inputs.lod && work.changed_inputs.contains(entities[i]))
                    || (check_assets
                        && caches.is_none_or(|c| c[i].meshes.intersects(&work.mesh_changes)))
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
pub(crate) fn select_lod(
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
    live: Query<Has<LodCutNode>>,
    mut changes: Changes,
    inputs: Query<Inputs>,
    mut nodes: Query<LodRow<'static>>,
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
    removed.compact.read().for_each(&mut record_removal);
    removed.extras.read().for_each(&mut record_removal);
    removed.renderer.read().for_each(&mut record_removal);
    removed.visibility.read().for_each(&mut record_removal);
    removed.mode.read().for_each(&mut record_removal);
    removed.level.read().for_each(&mut record_removal);
    removed.source.read().for_each(&mut record_removal);
    removed.layers.read().for_each(&mut record_removal);
    removed.gameplay.read().for_each(&mut record_removal);
    removed.authored.read().for_each(&mut record_removal);
    removed.skin.read().for_each(&mut record_removal);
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
        work.tier_sets.retain(|_, v| v.strong_count() != 0);
        work.slot_sets.retain(|_, v| v.strong_count() != 0);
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
    let active_layers = state.map(|s| &s.active_data_layers);
    if work.layers.as_ref() != active_layers {
        work.refresh = true;
        work.layers = active_layers.cloned();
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
    let group = |id: u32| groups.as_ref().and_then(|t| t.get(id));
    let has_groups = groups.as_ref().is_some_and(|g| !g.states.is_empty());
    let handoff_changed = work.has_groups != has_groups
        || work.detached.groups_changed()
        || (has_groups && groups.as_ref().is_some_and(DetectChanges::is_changed));
    work.groups_dirty = handoff_changed || (has_groups && (camera_changed || work.refresh));
    work.has_groups = has_groups;
    let group_inputs_changed = work.groups_dirty;
    stats.lod_scanned = nodes.count();
    let sparse = !camera_changed
        && !group_inputs_changed
        && !work.refresh
        && work.only_mesh_changes
        && collect_stationary(&nodes, work, &mut changes.candidates, stats.lod_scanned);
    stats.lod_visited = if sparse {
        changes.candidates.len()
    } else {
        stats.lod_scanned
    };
    let check_inputs = work.changed_inputs.lod;
    let check_assets = !work.changed_assets.is_empty();
    let mut last_parent = None;
    // Keep one loop body for both passes. A moving source streams contiguous
    // rows, while a stationary source visits only the recorded candidates.
    let (mut all, mut dirty) = if sparse {
        (
            None,
            Some(nodes.iter_many_mut(&*changes.candidates).matched()),
        )
    } else {
        (Some(nodes.iter_mut()), None)
    };
    while let Some((entity, mut node, mut window, effective, transform, cache, binding)) =
        if let Some(all) = &mut all {
            all.next()
        } else {
            dirty.as_mut().unwrap().fetch_next()
        }
    {
        let grouped = node.parent_group_id.is_some() || node.represents_group.is_some();
        // A lease update or cut switch since the previous selection is an
        // output of this pipeline. Only later edits invalidate the tier inputs.
        let node_changed = node.is_changed();
        let edited = node_changed
            && work
                .last_commit
                .is_none_or(|last| node.last_changed().is_newer_than(last, tick.this_run()));
        let added = node_changed && node.is_added();
        if edited || added {
            if !added {
                work.members.remove(entity);
            }
            work.members.add(entity, &node);
            if edited && (!added || !node.leased_lods.is_empty()) {
                work.targets.invalidate();
            }
        }
        let inputs_dirty =
            work.refresh || edited || (check_inputs && work.changed_inputs.contains(entity));
        let change = if inputs_dirty || effective.is_changed() {
            Some(Invalidation::Payload)
        } else if check_assets {
            invalidation(work, cache, binding)
        } else {
            None
        };
        let dirty = (grouped && group_inputs_changed) || change.is_some() || node_changed;
        if !dirty
            && !camera_changed
            && !(node.use_live_transform
                && transform.as_ref().is_some_and(DetectChanges::is_changed))
        {
            continue;
        }
        if added {
            share_tiers(&mut work.tier_sets, &mut node);
        }
        work.groups_dirty |= grouped;
        if node.use_live_transform
            && let Some(wt) = transform
            && (wt.is_changed() || edited)
        {
            let pos = wt.model.w_axis.truncate();
            if node.own_center != pos {
                node.own_center = pos;
            }
        }
        let metric_val = compute_metric_value(
            node.metric,
            &work.sources,
            tan_half_fov,
            node.own_center,
            node.own_radius,
        );
        let force_entry = node.parent_group_id.is_some_and(|id| {
            if let Some((previous, force)) = last_parent
                && id == previous
            {
                return force;
            }
            let force = group(id).is_some_and(|g| g.is_split || g.manual_pin_count > 0);
            last_parent = Some((id, force));
            force
        });
        let indexed = effective.registered();
        let (value, outside) = if indexed && node.metric == LodMetric::Distance {
            let d = metric_val / effective.scale;
            (d * d, metric_val > effective.max_range)
        } else {
            (metric_val, false)
        };
        if change.is_none()
            && !node_changed
            && !source_presence_changed
            // A leaf depends only on its own parent's force_entry, already
            // checked by both window paths. Proxies never cache their group
            // intent. The commit pass still evaluates changes to the cut.
            && !projection_changed
            && if indexed {
                window.hit(value, outside, force_entry)
            } else {
                window.contains(metric_val, force_entry)
            }
        {
            stats.lod_reused += 1;
            continue;
        }
        stats.lod_selected += 1;
        if inputs_dirty || added {
            let Ok(input) = inputs.get(entity) else {
                continue;
            };
            let (active, visible, mode) = gates(&input, views, state);
            window.visible = visible;
            window.demand =
                (active && (visible || mode == AssetLoadMode::AlwaysResident)).then_some(mode);
        }
        let visible = window.visible;
        if !indexed {
            window.record(&node, metric_val, force_entry, visible);
        }
        let resident = window.demand == Some(AssetLoadMode::AlwaysResident);
        let wants_lease_any =
            resident || (window.demand == Some(AssetLoadMode::Auto) && !work.sources.is_empty());
        // If the proxy has been evicted, request it on the frame of collapse.
        // The commit stage will keep the fine children visible until it returns.
        let proxy = node.represents_group.and_then(group);
        let rep_wants_reload = proxy.is_some_and(|g| {
            g.wants_proxy_reload
                || (g.is_split
                    && g.intent(compute_metric_value(
                        g.metric,
                        &work.sources,
                        tan_half_fov,
                        g.center,
                        g.radius,
                    ))
                    .need_proxy)
        });
        let manual = window.demand == Some(AssetLoadMode::OnDemand) && !work.sources.is_empty();
        let intent = if indexed {
            let Some(rule) = changes
                .rules
                .as_deref()
                .and_then(|t| t.get(effective.index))
            else {
                continue;
            };
            stats.lod_rule_reads += 1;
            window.record_rule(
                rule,
                value,
                outside,
                force_entry,
                node.represents_group.is_some(),
            );
            rule.select(value, outside, node.active_lod, force_entry)
        } else {
            let target = select_ideal_lod_tier(&node, metric_val, force_entry);
            let prefetch = target
                .unwrap_or(node.tiers.len())
                .checked_sub(1)
                .filter(|&i| {
                    let tier = &node.tiers[i];
                    !is_within_enter(node.metric, metric_val, tier)
                        && is_within_preload(node.metric, metric_val, tier)
                });
            rules::Intent { target, prefetch }
        };
        window.prefetch = intent.prefetch.filter(|_| wants_lease_any).map(|i| i as u8);
        let target = intent.target;
        let target_lod = target
            .filter(|_| wants_lease_any || manual)
            .map(|idx| idx as u8);
        let retarget = node.target_lod != target_lod;
        let mut desired = SmallVec::<[(u8, u8); 4]>::new();
        if wants_lease_any {
            for idx in 0..node.tiers.len() {
                let idx_u8 = idx as u8;
                let is_entry = idx_u8 == node.entry_lod;
                // A near camera falls inside every coarser range. Keep the
                // selected tier and only the immediately approaching boundary.
                let in_preload = intent.prefetch == Some(idx);
                let keep_entry_safety = is_entry && (force_entry || (grouped && target.is_some()));
                let force_reload = is_entry && rep_wants_reload;
                if target == Some(idx) || in_preload || keep_entry_safety || force_reload {
                    let prio = if force_reload {
                        PRIORITY_CRITICAL
                    } else if keep_entry_safety
                        || (is_entry && !in_preload)
                        || node.represents_group.is_some()
                        || resident
                    {
                        PRIORITY_HIGH
                    } else if in_preload {
                        PRIORITY_LOW
                    } else {
                        PRIORITY_NORMAL
                    };
                    desired.push((idx_u8, prio));
                }
            }
        }
        if manual && let Some(idx) = target_lod {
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
            && !rep_wants_reload
            && !proxy.is_some_and(|g| g.self_ready != node.reported_ready_as_proxy)
        {
            continue;
        }
        if retarget {
            work.targets.before(&node);
            stats.lod_switches += usize::from(node.target_lod.is_some() && target_lod.is_some());
            node.target_lod = target_lod;
        }
        let tiers = if same_tiers && change != Some(Invalidation::Payload) {
            cache.map(|c| c.tiers.clone()).unwrap_or_default()
        } else {
            PreparedTiers::new()
        };
        work.jobs.push(Job {
            entity,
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
            forced_entry: force_entry && target_lod.is_some(),
            metric: metric_val,
            desired,
            meshes: SmallVec::new(),
            tiers,
            checked: None,
        });
    }
    work.members.finish();
}

#[allow(clippy::type_complexity)]
pub(crate) fn mesh_demand(
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    state: Option<Res<WorldStreamingState>>,
    descriptors: Option<Res<MeshDescriptors>>,
    nodes: Query<(
        &LodCutNode,
        Option<&MeshRenderer>,
        Option<&CompactMeshRenderer>,
    )>,
    inputs: Query<Inputs>,
    fixed: Query<
        (Entity, Option<&CachedBindings>, Option<&MeshBinding>),
        (
            Or<(With<MeshRenderer>, With<CompactMeshRenderer>)>,
            Without<LodCutNode>,
        ),
    >,
) {
    let work = &mut *work;
    let stats = &mut *stats;
    let geometry = |renderer: &CompactMeshRenderer, tier: u8| {
        descriptors
            .as_deref()
            .and_then(|d| d.get(renderer.handle()))
            .and_then(|model| model.levels.get(tier as usize))
            .map_or(AssetUid::NIL, |level| level.geometry)
    };
    for job in &mut work.jobs {
        if !job.tiers.is_empty() || job.desired.is_empty() {
            continue;
        }
        let Ok((node, mr, compact)) = nodes.get(job.entity) else {
            continue;
        };
        stats.mesh_scanned += 1;
        for &(tier, _) in &job.desired {
            let t = &node.tiers[tier as usize];
            job.meshes.push(if let Some(renderer) = compact {
                geometry(renderer, tier)
            } else if t.use_renderer_mesh {
                mr.map_or(AssetUid::NIL, |m| m.mesh.uid)
            } else {
                t.mesh
            });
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
        let (active, visible, mode) = gates(&input, work.views, state.as_deref());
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
                meshes.push(input.compact.map_or_else(
                    || input.renderer.unwrap().mesh.uid,
                    |renderer| geometry(renderer, 0),
                ));
            }
        }
        work.jobs.push(Job {
            entity,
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
