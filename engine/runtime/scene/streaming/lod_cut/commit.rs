//! Apply group decisions in topological order, then switch complete bindings.
//! Neither phase writes authored Visibility, mesh slots or load policy.
use super::*;
use crate::ecs::DetectChangesMut;

fn evaluate_groups(
    groups: &mut GroupResidencyTable,
    sources: &SourceList,
    tan_half_fov: f32,
    split: &mut Vec<u32>,
) -> bool {
    let mut changed = false;
    for &idx in &groups.eval_order {
        let parent_allows = groups.states[idx]
            .parent_group_id
            .is_none_or(|id| groups.get(id).is_some_and(|p| p.is_split));
        let group = &mut groups.states[idx];
        let old = (group.is_split, group.wants_proxy_reload);
        if !parent_allows {
            group.is_split = false;
            group.wants_proxy_reload = false;
        } else {
            group.evaluate_split(compute_metric_value(
                group.metric,
                sources,
                tan_half_fov,
                group.center,
                group.radius,
            ));
        }
        changed |= old != (group.is_split, group.wants_proxy_reload);
        if group.is_split {
            split.push(group.group_id);
        }
    }
    changed
}

fn in_cut(groups: Option<&GroupResidencyTable>, parent: Option<u32>, proxy: Option<u32>) -> bool {
    let split = |id| groups.and_then(|t| t.get(id)).is_some_and(|g| g.is_split);
    parent.is_none_or(split) && !proxy.is_some_and(split)
}

fn allowed_tier(
    job: &Job,
    state: &LodState,
    input: &Lod,
    parent: Option<u32>,
    proxy: Option<u32>,
    groups: Option<&GroupResidencyTable>,
    rules: &rules::LodRuleTable,
) -> Option<u8> {
    if !job.visible || !in_cut(groups, parent, proxy) {
        return None;
    }
    if parent.is_some() && !job.forced_entry {
        // A parent can split after selection once its last child becomes ready.
        let rule = if input.registered() {
            rules.get(input.index)?
        } else {
            rules::LodRule::single()
        };
        rule.select(job.metric, false, state.active_lod(), true)
            .target
            .map(|i| i as u8)
    } else {
        state.target_lod()
    }
}

/// Freeze the whole ready set. In particular, two levels with one geometry
/// can have different palettes. A pending level retains only its boundary.
fn distance_payload(
    input: &Lod,
    rules: &rules::LodRuleTable,
    job: &Job,
    outgoing: Option<&MeshBinding>,
    lifecycle: &AssetLifecycleManager,
) -> Option<Arc<crate::render::driven::lod::Payload>> {
    use crate::render::driven::lod::{DrawTier, Payload};
    let rule = rules.get(input.index)?;
    if rule.metric != LodMetric::Distance || rule.bands.len() < 2 {
        return None;
    }
    let mut revision = std::collections::hash_map::DefaultHasher::new();
    input.index.hash(&mut revision);
    rule.hash(&mut revision);
    let prior = outgoing
        .and_then(|b| b.0.as_ref())
        .filter(|p| p.ready(lifecycle));
    let tiers = rule
        .bands
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let level = i as u8;
            let graph = job
                .tiers
                .iter()
                .find(|(index, _)| *index == level)
                .map(|(_, p)| p)
                .or_else(|| {
                    prior.filter(|_| outgoing.is_some_and(|b| b.committed_level() == level))
                })?;
            if graph.mesh.is_nil() {
                return None;
            }
            Some(DrawTier {
                level,
                enter_sq: b.enter,
                exit_sq: b.exit,
                geometry: graph.mesh,
                materials: Arc::from(graph.materials.as_slice()),
                ready: graph.ready(lifecycle),
            })
        })
        .collect();
    Some(Arc::new(Payload {
        revision: revision.finish(),
        entry: rule.entry,
        tiers,
        max_range: input.max_range,
        distance_scale: input.scale,
    }))
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn commit_bindings(
    mode: Option<Res<crate::render::driven::SubmissionMode>>,
    rules: Res<rules::LodRuleTable>,
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    lifecycle: Res<AssetLifecycleManager>,
    mut groups: Option<ResMut<GroupResidencyTable>>,
    mut state: Option<ResMut<WorldStreamingState>>,
    mut commands: Commands,
    cached: Query<(&WorldBounds, &CachedBindings)>,
    mut nodes: Query<
        (
            Entity,
            Option<(&mut LodState, &Lod, Option<&HlodMember>, Option<&HlodProxy>)>,
            Option<&mut MeshBinding>,
            Option<&SkinPose>,
            Option<&CellMembership>,
        ),
        crate::ecs::Or<(With<Lod>, With<MeshRenderer>)>,
    >,
) {
    let work = &mut *work;
    let stats = &mut *stats;
    work.next_split.clear();
    if work.groups_dirty
        && let Some(groups) = groups.as_mut()
        && evaluate_groups(
            groups.bypass_change_detection(),
            &work.sources,
            work.tan_half_fov,
            &mut work.next_split,
        )
    {
        groups.set_changed();
    }
    // Only a change to the final cut can affect a stable sibling. Include
    // external changes to group membership and removal of the last group.
    if work.groups_dirty && work.next_split != work.split_groups {
        work.switched.clear();
        work.switched.extend(work.split_groups.iter().copied());
        for &id in &work.next_split {
            if !work.switched.remove(&id) {
                work.switched.insert(id);
            }
        }
        std::mem::swap(&mut work.next_split, &mut work.split_groups);
        work.scheduled.clear();
        work.scheduled.extend(work.jobs.iter().map(|j| j.entity));
        // Visit only switched groups in evaluation order. A nested proxy can
        // occur in both a parent and a child list. Commit each entity once,
        // against the final cut after *all* group decisions have been made.
        let members = work
            .split_groups
            .iter()
            .chain(&work.next_split)
            .filter(|id| work.switched.contains(*id))
            .flat_map(|&id| work.members.get(id));
        for &entity in members {
            if !work.scheduled.insert(entity) {
                continue;
            }
            let Ok((_, Some((state, input, member, proxy)), binding, ..)) = nodes.get(entity)
            else {
                continue;
            };
            let visible = in_cut(groups.as_deref(), member.map(|m| m.0), proxy.map(|m| m.0));
            if visible == binding.is_some_and(MeshBinding::is_visible) {
                continue;
            }
            let Ok((bounds, cache)) = cached.get(entity) else {
                continue;
            };
            if !state.visible() {
                continue;
            }
            let rule = if input.registered() {
                let Some(rule) = rules.get(input.index) else {
                    continue;
                };
                rule
            } else {
                rules::LodRule::single()
            };
            work.jobs.push(Job {
                entry: rule.entry,
                entity,
                retargeted: false,
                visible,
                manual: false,
                reuse_tiers: TierReuse::None,
                forced_entry: false,
                metric: if visible && member.is_some() {
                    let metric = compute_metric_value(
                        rule.metric,
                        &work.sources,
                        work.tan_half_fov,
                        bounds.center,
                        bounds.radius,
                    );
                    if rule.metric == LodMetric::Distance {
                        let d = metric / input.scale;
                        d * d
                    } else {
                        metric
                    }
                } else {
                    0.
                },
                desired: SmallVec::new(),
                meshes: SmallVec::new(),
                tiers: cache.tiers.clone(),
                checked: None,
            });
        }
    }
    for job in work.jobs.drain(..) {
        let Ok((_, node, binding, pose, cell)) = nodes.get_mut(job.entity) else {
            continue;
        };
        let ideal = if let Some((n, input, parent, proxy)) = node.as_ref() {
            allowed_tier(
                &job,
                n,
                input,
                parent.map(|p| p.0),
                proxy.map(|p| p.0),
                groups.as_deref(),
                &rules,
            )
        } else {
            job.visible.then_some(0)
        };
        let payload = if let Some((_, input, None, None)) = node.as_ref()
            && ideal.is_some()
            && pose.is_none()
        {
            distance_payload(input, &rules, &job, binding.as_deref(), &lifecycle)
        } else {
            None
        };
        let mut node = node.map(|n| n.0);
        let candidate = ideal.and_then(|ideal| {
            let checked = job.checked.filter(|&(revision, _)| {
                revision == lifecycle.readiness_revision()
                    && node
                        .as_ref()
                        .is_none_or(|node| node.target_lod() == Some(ideal))
            });
            job.tiers
                .iter()
                .find(|(idx, p)| {
                    *idx == ideal && checked.map_or_else(|| p.ready(&lifecycle), |(_, ready)| ready)
                })
                .or_else(|| {
                    let n = node.as_ref()?;
                    if n.active_lod().is_some() || job.entry == ideal {
                        return None;
                    }
                    job.tiers
                        .iter()
                        .find(|(idx, p)| *idx == job.entry && p.ready(&lifecycle))
                })
        });
        if candidate.is_none()
            && ideal.is_some()
            && !job.tiers.is_empty()
            && node.as_ref().is_none_or(|n| n.active_lod().is_some())
            && binding
                .as_ref()
                .and_then(|b| b.0.as_ref())
                .is_some_and(|p| p.ready(&lifecycle))
        {
            // Preserve the outgoing palette and geometry together while streaming.
            if let Some(mut b) = binding
                && b.2 != payload
            {
                b.2 = payload;
            }
            continue;
        }
        // Keep an extraction carrier even when the range anchor and entry
        // have never been drawable. Preserve the outgoing ready binding above
        // first. The carrier owns a complete palette, not the final LOD:
        // Selection consumes the unchanged ready set for both main and shadow.
        let candidate = candidate.or_else(|| {
            use crate::render::driven::SubmissionMode;
            if !matches!(
                mode.as_deref(),
                Some(SubmissionMode::Cpu | SubmissionMode::Gpu)
            ) {
                return None;
            }
            let submitted = payload.as_ref()?;
            job.tiers.iter().find(|(level, graph)| {
                submitted
                    .tiers
                    .iter()
                    .any(|t| t.level == *level && t.geometry == graph.mesh && t.ready)
            })
        });
        if let Some(n) = node.as_mut() {
            let next = candidate.map(|(idx, _)| *idx);
            if n.active_lod() != next {
                n.set_active(next);
            }
            if candidate.is_some()
                && let Some(cell) = cell
                && let Some(state) = state.as_mut()
                && let Some(&idx) = state.cell_index.get(&cell.0)
                && state.cells[idx].status == CellStatus::Mounted
            {
                state.cells[idx].status = CellStatus::Active;
            }
        }
        let next = MeshBinding(
            candidate.map(|(_, p)| p.clone()),
            candidate.and_then(|_| pose.cloned()),
            payload,
            candidate.map_or(0, |(idx, _)| *idx),
        );
        if let Some(mut binding) = binding {
            if *binding == next {
                continue;
            }
            *binding = next;
        } else {
            commands.entity(job.entity).insert(next);
        }
        stats.bindings_committed += 1;
    }
}
