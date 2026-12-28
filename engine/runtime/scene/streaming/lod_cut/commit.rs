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

fn allowed_tier(job: &Job, node: &LodCutNode, groups: Option<&GroupResidencyTable>) -> Option<u8> {
    if !job.visible || !in_cut(groups, node.parent_group_id, node.represents_group) {
        return None;
    }
    // If selection already forced the entry, the same metric and active
    // tier would select the same target. A newly split parent needs a retry.
    if node.parent_group_id.is_some() && !job.forced_entry {
        // The parent can become split this frame, once the entry tier is ready.
        select_ideal_lod_tier(node, job.metric, true).map(|v| v as u8)
    } else {
        node.target_lod
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn commit_bindings(
    tick: crate::ecs::system::SystemChangeTick,
    mut work: ResMut<BindingWork>,
    mut stats: ResMut<BindingStats>,
    store: Res<AssetStore>,
    lifecycle: Res<AssetLifecycleManager>,
    mut groups: Option<ResMut<GroupResidencyTable>>,
    mut state: Option<ResMut<WorldStreamingState>>,
    mut commands: Commands,
    cached: Query<(&LodWindow, &CachedBindings)>,
    mut nodes: Query<
        (
            Entity,
            Option<&mut LodCutNode>,
            Option<&mut MeshBinding>,
            Option<&MeshRenderer>,
            Option<&CompactMeshRenderer>,
            Option<&SkinPose>,
            Option<&SectionMembership>,
        ),
        crate::ecs::Or<(
            With<LodCutNode>,
            With<MeshRenderer>,
            With<CompactMeshRenderer>,
        )>,
    >,
) {
    let work = &mut *work;
    work.last_commit = Some(tick.this_run());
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
            let Ok((_, Some(node), binding, ..)) = nodes.get(entity) else {
                continue;
            };
            let visible = in_cut(
                groups.as_deref(),
                node.parent_group_id,
                node.represents_group,
            );
            if visible == binding.is_some_and(MeshBinding::is_visible) {
                continue;
            }
            let Ok((window, cache)) = cached.get(entity) else {
                continue;
            };
            if !window.visible {
                continue;
            }
            work.jobs.push(Job {
                entity,
                retargeted: false,
                visible,
                manual: false,
                reuse_tiers: TierReuse::None,
                forced_entry: false,
                metric: if visible && node.parent_group_id.is_some() {
                    compute_metric_value(
                        node.metric,
                        &work.sources,
                        work.tan_half_fov,
                        node.own_center,
                        node.own_radius,
                    )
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
        let Ok((_, mut node, binding, renderer, compact, pose, section)) =
            nodes.get_mut(job.entity)
        else {
            continue;
        };
        let ideal = if let Some(n) = node.as_ref() {
            allowed_tier(&job, n, groups.as_deref())
        } else {
            job.visible.then_some(0)
        };
        let candidate = ideal.and_then(|ideal| {
            let checked = job.checked.filter(|&(revision, _)| {
                revision == lifecycle.readiness_revision()
                    && node
                        .as_ref()
                        .is_none_or(|node| node.target_lod == Some(ideal))
            });
            job.tiers
                .iter()
                .find(|(idx, p)| {
                    *idx == ideal && checked.map_or_else(|| p.ready(&lifecycle), |(_, ready)| ready)
                })
                .or_else(|| {
                    let n = node.as_ref()?;
                    if n.active_lod.is_some() || n.entry_lod == ideal {
                        return None;
                    }
                    job.tiers
                        .iter()
                        .find(|(idx, p)| *idx == n.entry_lod && p.ready(&lifecycle))
                })
        });
        if candidate.is_none()
            && ideal.is_some()
            && !job.tiers.is_empty()
            && node.as_ref().is_none_or(|n| n.active_lod.is_some())
            && binding
                .as_ref()
                .and_then(|b| b.0.as_ref())
                .is_some_and(|p| p.ready(&lifecycle))
        {
            // Preserve the outgoing palette and geometry together while streaming.
            continue;
        }
        if let Some(n) = node.as_mut() {
            let next = candidate.map(|(idx, _)| *idx);
            if n.active_lod != next {
                n.active_lod = next;
            }
            if let Some((_, graph)) = candidate {
                if renderer.is_none() && compact.is_none() {
                    // Procedural proxy tiers can exist without an authored renderer.
                    commands.entity(job.entity).insert(MeshRenderer {
                        mesh: store.mesh_handle(graph.mesh),
                        materials: Vec::new(),
                        cast_shadow: true,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: DEFAULT_RENDER_LAYER_MASK,
                    });
                }
                if let Some(section) = section
                    && let Some(state) = state.as_mut()
                    && let Some(&idx) = state.section_to_box_index.get(&section.0)
                    && state.boxes[idx].status == SectionBoxStatus::Stage2Loaded
                {
                    state.boxes[idx].status = SectionBoxStatus::Active;
                }
            }
        }
        let next = MeshBinding(
            candidate.map(|(_, p)| p.clone()),
            candidate.and_then(|_| pose.cloned()),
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
