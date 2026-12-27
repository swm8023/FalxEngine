//! LOD selection is independent of payload readiness. The following system
//! resolves tier references and fixed renderers into requests for actual meshes.
use super::*;

#[derive(crate::ecs::query::QueryData)]
pub(crate) struct Inputs {
    renderer: Option<Ref<'static, MeshRenderer>>,
    visibility: Option<Ref<'static, Visibility>>,
    mode: Option<Ref<'static, AssetLoadMode>>,
    level: Option<Ref<'static, LevelActivity>>,
    source: Option<Ref<'static, SourceActivity>>,
    layers: Option<Ref<'static, DataLayerMembership>>,
    gameplay: Option<Ref<'static, InstanceMaterialOverrides>>,
    authored: Option<Ref<'static, AuthoredMaterialOverrides>>,
    skin: Option<Ref<'static, SkinPose>>,
}

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Removals<'w, 's> {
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

fn changed(input: &InputsItem<'_, '_>) -> bool {
    input
        .renderer
        .as_ref()
        .is_some_and(DetectChanges::is_changed)
        || input
            .visibility
            .as_ref()
            .is_some_and(DetectChanges::is_changed)
        || input.mode.as_ref().is_some_and(DetectChanges::is_changed)
        || input.level.as_ref().is_some_and(DetectChanges::is_changed)
        || input.source.as_ref().is_some_and(DetectChanges::is_changed)
        || input.layers.as_ref().is_some_and(DetectChanges::is_changed)
        || input
            .gameplay
            .as_ref()
            .is_some_and(DetectChanges::is_changed)
        || input
            .authored
            .as_ref()
            .is_some_and(DetectChanges::is_changed)
        || input.skin.as_ref().is_some_and(DetectChanges::is_changed)
}

fn invalidation(
    work: &BindingWork,
    cache: Option<&CachedBindings>,
    binding: Option<&MeshBinding>,
) -> Option<Invalidation> {
    let changes = &work.changed_assets;
    if changes.is_empty() {
        return None;
    }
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
            || views.draws(DEFAULT_RENDER_LAYER_MASK, true),
            |mr| views.draws(mr.render_layer_mask, mr.cast_shadow),
        );
    let mode = input.mode.as_deref().copied().unwrap_or_default();
    (active, display, mode)
}

fn share_tiers(pool: &mut HashMap<u64, Weak<[LodTierRef]>>, node: &mut Mut<'_, LodCutNode>) {
    let mut key = DefaultHasher::new();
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
    live: Query<()>,
    mut nodes: Query<(
        Entity,
        &mut LodCutNode,
        Option<Ref<WorldTransform>>,
        Inputs,
        Option<&CachedBindings>,
        Option<&MeshBinding>,
    )>,
) {
    let work = &mut *work;
    let stats = &mut *stats;
    // Retire weak slots after replacement as well as despawn. A long-lived
    // entity can change its outfit indefinitely without removing a component.
    let replaced = stats.materials_rebuilt != 0 || stats.leases_released != 0;
    *stats = BindingStats::default();
    work.jobs.clear();
    work.cut_checks.clear();
    work.targets.begin();
    work.removed.clear();
    // Changed<T> alone cannot detect the removal of an override or gate.
    let mut had_removals = false;
    let mut record_removal = |e| {
        had_removals = true;
        if live.contains(e) {
            work.removed.insert(e);
        }
    };
    removed.renderer.read().for_each(&mut record_removal);
    removed.visibility.read().for_each(&mut record_removal);
    removed.mode.read().for_each(&mut record_removal);
    removed.level.read().for_each(&mut record_removal);
    removed.source.read().for_each(&mut record_removal);
    removed.layers.read().for_each(&mut record_removal);
    removed.gameplay.read().for_each(&mut record_removal);
    removed.authored.read().for_each(&mut record_removal);
    removed.skin.read().for_each(&mut record_removal);
    removed.lod.read().for_each(&mut record_removal);
    work.detached.owners().for_each(&mut record_removal);
    if had_removals || replaced {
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
    let camera_changed =
        work.tan_half_fov != tan_half_fov || !work.sources.iter().copied().eq(incoming());
    if camera_changed {
        work.sources.clear();
        work.sources.extend(incoming());
        work.tan_half_fov = tan_half_fov;
    }
    let group = |id: u32| groups.as_ref().and_then(|t| t.get(id));
    // A sibling may close the last hole of a replacement set. Decide whether
    // the whole cut needs reevaluation before skipping any unchanged members.
    let has_groups = groups.as_ref().is_some_and(|g| !g.states.is_empty());
    let mut ungrouped_changed = false;
    work.groups_dirty = work.has_groups != has_groups
        || work.detached.groups_changed()
        || (has_groups
            && (camera_changed
                || work.refresh
                || groups.as_ref().is_some_and(DetectChanges::is_changed)
                || nodes
                    .iter_mut()
                    .any(|(entity, node, transform, input, cache, binding)| {
                        stats.lod_scanned += 1;
                        let changed = node.is_changed()
                            || changed(&input)
                            || work.removed.contains(&entity)
                            || invalidation(work, cache, binding).is_some()
                            || node.use_live_transform
                                && transform.as_ref().is_some_and(DetectChanges::is_changed);
                        let grouped =
                            node.parent_group_id.is_some() || node.represents_group.is_some();
                        ungrouped_changed |= changed && !grouped;
                        changed && grouped
                    })));
    work.has_groups = has_groups;
    if has_groups && !work.groups_dirty && !ungrouped_changed {
        return;
    }
    for (entity, mut node, transform, input, cache, binding) in &mut nodes {
        stats.lod_scanned += 1;
        let grouped = node.parent_group_id.is_some() || node.represents_group.is_some();
        // A lease update or cut switch since the previous selection is an
        // output of this pipeline. Only later edits invalidate the tier inputs.
        let edited = node.is_changed()
            && work
                .last_commit
                .is_none_or(|last| node.last_changed().is_newer_than(last, tick.this_run()));
        if edited {
            work.targets.invalidate();
        }
        let inputs_dirty = work.refresh
            || edited
            || changed(&input)
            || (!work.removed.is_empty() && work.removed.contains(&entity));
        let change = if inputs_dirty {
            Some(Invalidation::Payload)
        } else {
            invalidation(work, cache, binding)
        };
        let dirty = (grouped && work.groups_dirty) || change.is_some() || node.is_changed();
        if !dirty
            && !camera_changed
            && !(node.use_live_transform
                && transform.as_ref().is_some_and(DetectChanges::is_changed))
        {
            continue;
        }
        if node.is_added() {
            share_tiers(&mut work.tier_sets, &mut node);
        }
        stats.lod_selected += 1;
        if node.use_live_transform
            && let Some(wt) = transform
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
        let (active, visible, load_mode) = gates(&input, views, state);
        let wants_lease_any = active
            && match load_mode {
                AssetLoadMode::AlwaysResident => true,
                AssetLoadMode::Auto => visible && !work.sources.is_empty(),
                AssetLoadMode::OnDemand => false,
            };
        let parent = node.parent_group_id.and_then(group);
        let parent_split = parent.is_some_and(|g| g.is_split);
        let parent_pinned = parent.is_some_and(|g| g.manual_pin_count > 0);
        // If the proxy has been evicted, request it on the frame of collapse.
        // The commit stage will keep the fine children visible until it returns.
        let proxy = node.represents_group.and_then(group);
        let rep_wants_reload = proxy.is_some_and(|g| {
            g.wants_proxy_reload
                || g.is_split
                    && g.manual_pin_count == 0
                    && (!g.data_layer_active
                        || wants_exit_detail(
                            g.metric,
                            compute_metric_value(
                                g.metric,
                                &work.sources,
                                tan_half_fov,
                                g.center,
                                g.radius,
                            ),
                            g.exit_threshold,
                        ))
        });
        let manual = load_mode == AssetLoadMode::OnDemand && visible && !work.sources.is_empty();
        let target = select_ideal_lod_tier(&node, metric_val, parent_pinned || parent_split);
        let target_lod = target
            .filter(|_| wants_lease_any || manual)
            .map(|idx| idx as u8);
        let retarget = node.target_lod != target_lod;
        let mut desired = SmallVec::<[(u8, u8); 4]>::new();
        if wants_lease_any {
            for (idx, tier) in node.tiers.iter().enumerate() {
                let idx_u8 = idx as u8;
                let is_entry = idx_u8 == node.entry_lod;
                // A near camera falls inside every coarser range. Keep the
                // selected tier and only the immediately approaching boundary.
                let in_preload = idx + 1 == target.unwrap_or(node.tiers.len())
                    && !is_within_enter(node.metric, metric_val, tier)
                    && is_within_preload(node.metric, metric_val, tier);
                let keep_entry_safety = is_entry
                    && (parent_pinned
                        || parent_split
                        || ((node.parent_group_id.is_some() || node.represents_group.is_some())
                            && target.is_some()));
                let force_reload = is_entry && rep_wants_reload;
                if target == Some(idx) || in_preload || keep_entry_safety || force_reload {
                    let prio = if force_reload {
                        PRIORITY_CRITICAL
                    } else if is_entry
                        || node.represents_group.is_some()
                        || load_mode == AssetLoadMode::AlwaysResident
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
            if grouped && work.groups_dirty && visible && cache.is_some() {
                work.cut_checks.push(CutCheck {
                    entity,
                    metric: metric_val,
                    parent: node.parent_group_id,
                    proxy: node.represents_group,
                    displayed: binding.is_some_and(MeshBinding::is_visible),
                });
            }
            continue;
        }
        work.targets.before(&node);
        if retarget {
            node.target_lod = target_lod;
        }
        let tiers = if same_tiers && change != Some(Invalidation::Payload) {
            cache.map(|c| c.tiers.clone()).unwrap_or_default()
        } else {
            PreparedTiers::new()
        };
        work.jobs.push(Job {
            entity,
            visible,
            manual,
            reuse_tiers: change != Some(Invalidation::Payload),
            metric: metric_val,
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
    state: Option<Res<WorldStreamingState>>,
    nodes: Query<(&LodCutNode, Option<&MeshRenderer>)>,
    fixed: Query<
        (
            Entity,
            Inputs,
            Option<&CachedBindings>,
            Option<&MeshBinding>,
        ),
        (With<MeshRenderer>, Without<LodCutNode>),
    >,
) {
    let work = &mut *work;
    let stats = &mut *stats;
    for job in &mut work.jobs {
        if !job.tiers.is_empty() || job.desired.is_empty() {
            continue;
        }
        let Ok((node, mr)) = nodes.get(job.entity) else {
            continue;
        };
        stats.mesh_scanned += 1;
        for &(tier, _) in &job.desired {
            let t = &node.tiers[tier as usize];
            job.meshes.push(if t.use_renderer_mesh {
                mr.map_or(AssetUid::NIL, |m| m.mesh.uid)
            } else {
                t.mesh
            });
        }
    }
    for (entity, input, cache, binding) in &fixed {
        stats.mesh_scanned += 1;
        let dirty = work.refresh
            || changed(&input)
            || (!work.removed.is_empty() && work.removed.contains(&entity));
        let tiers = if dirty {
            PreparedTiers::new()
        } else {
            match invalidation(work, cache, binding) {
                None => continue,
                Some(Invalidation::Ready) => cache.map(|c| c.tiers.clone()).unwrap_or_default(),
                Some(Invalidation::Payload) => PreparedTiers::new(),
            }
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
                meshes.push(input.renderer.unwrap().mesh.uid);
            }
        }
        work.jobs.push(Job {
            entity,
            visible,
            manual: mode == AssetLoadMode::OnDemand,
            reuse_tiers: false,
            metric: 0.,
            desired,
            meshes,
            tiers,
            checked: None,
        });
    }
    stats.mesh_changed = work.jobs.len();
}
