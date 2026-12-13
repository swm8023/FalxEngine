use super::RenderGraph;
use super::handle::{RgTextureAspect, SubresourceRange};
use super::pass::{BarrierKind, PassFlags, ResourceRef, RgBarrier};
use super::resource::ResourceStateFlags;
use std::ops::Range;

#[derive(Clone)]
enum ResourceStateTracker {
    Whole(ResourceStateFlags),
    /// Points into `cache.subresource_states` of size `mips * layers * aspects`.
    Split {
        range: Range<u32>,
        mips: u16,
        layers: u16,
        aspects: u16,
    },
}

/// Synthesizes per-pass Transition, UAV, and Epilogue barriers using:
/// - Whole-resource O(1) Fast Path + lazy subresource expansion + automatic re-folding
/// - Adjacent Mip/Layer barrier coalescing
/// - Cross-pass Look-Ahead compatible read-state merging
/// - Default UAV barrier insertion with explicit `AllowUavOverlap` opt-out
pub(crate) fn synthesize_barriers<Env>(graph: &mut RenderGraph<'_, Env>, alive_passes: &[u16]) {
    let tex_count = graph.cache.textures.len();
    let buf_count = graph.cache.buffers.len();

    let mut tex_trackers: Vec<ResourceStateTracker> = graph
        .cache
        .textures
        .iter()
        .map(|t| ResourceStateTracker::Whole(t.initial_state()))
        .collect();
    let mut buf_trackers: Vec<ResourceStateFlags> = graph
        .cache
        .buffers
        .iter()
        .map(|b| b.initial_state())
        .collect();

    for (order_idx, &pid) in alive_passes.iter().enumerate() {
        let barrier_start = graph.cache.barriers.len() as u32;
        let allow_uav_overlap = graph.passes[pid as usize]
            .flags
            .contains(PassFlags::ALLOW_UAV_OVERLAP);
        let acc_range = graph.passes[pid as usize].accesses.clone();

        // Collect deduplicated per-resource/subresource target states within this pass.
        let mut merged_reqs: Vec<(ResourceRef, SubresourceRange, ResourceStateFlags)> = Vec::new();
        for a_idx in acc_range.start..acc_range.end {
            let acc = &graph.cache.accesses[a_idx as usize];
            if let Some((_, _, st)) = merged_reqs
                .iter_mut()
                .find(|(r, sr, _)| *r == acc.resource && *sr == acc.subresource)
            {
                *st |= acc.required_state;
            } else {
                merged_reqs.push((acc.resource, acc.subresource, acc.required_state));
            }
        }

        for (resource, subresource, mut required_state) in merged_reqs {
            // Look-Ahead Read State Promotion: if read-only, merge compatible subsequent reads
            // before the next writer to eliminate intermediate read-to-read transitions.
            if required_state.is_read_only() {
                let is_depth = match resource {
                    ResourceRef::Texture(t) => graph.cache.textures[t as usize].desc().is_depth_format(),
                    ResourceRef::Buffer(_) => false,
                };
                required_state = look_ahead_merge_reads(
                    graph,
                    alive_passes,
                    order_idx,
                    resource,
                    subresource,
                    required_state,
                    is_depth,
                );
            }

            match resource {
                ResourceRef::Texture(t_idx) => {
                    let desc = graph.cache.textures[t_idx as usize].desc();
                    transition_texture(
                        &mut tex_trackers[t_idx as usize],
                        &mut graph.cache.subresource_states,
                        &mut graph.cache.barriers,
                        pid,
                        t_idx,
                        desc.mip_levels.max(1) as u16,
                        desc.size[2].max(1) as u16,
                        subresource,
                        required_state,
                        allow_uav_overlap,
                    );
                }
                ResourceRef::Buffer(b_idx) => {
                    let old_state = buf_trackers[b_idx as usize];
                    if old_state != required_state {
                        graph.cache.barriers.push(RgBarrier {
                            pass_id: pid,
                            resource,
                            kind: BarrierKind::Transition,
                            old_state,
                            new_state: required_state,
                            subresource: SubresourceRange::ALL,
                            alias_prev_resource: None,
                        });
                    } else if old_state.is_uav()
                        && required_state.is_uav()
                        && !allow_uav_overlap
                    {
                        graph.cache.barriers.push(RgBarrier {
                            pass_id: pid,
                            resource,
                            kind: BarrierKind::Uav,
                            old_state,
                            new_state: required_state,
                            subresource: SubresourceRange::ALL,
                            alias_prev_resource: None,
                        });
                    }
                    buf_trackers[b_idx as usize] = required_state;
                }
            }
        }

        let barrier_end = graph.cache.barriers.len() as u32;
        graph.passes[pid as usize].pre_barriers = barrier_start..barrier_end;
    }

    // Epilogue Barriers for External / Extracted resources needing a specific final_state.
    for t_idx in 0..tex_count {
        let tex = &graph.cache.textures[t_idx];
        if tex.is_culled {
            continue;
        }
        let Some(final_state) = tex.final_state() else {
            continue;
        };
        if final_state == ResourceStateFlags::UNDEFINED {
            continue;
        }
        let desc = tex.desc();
        transition_texture(
            &mut tex_trackers[t_idx],
            &mut graph.cache.subresource_states,
            &mut graph.cache.epilogue_barriers,
            u16::MAX,
            t_idx as u16,
            desc.mip_levels.max(1) as u16,
            desc.size[2].max(1) as u16,
            SubresourceRange::ALL,
            final_state,
            true,
        );
    }

    for b_idx in 0..buf_count {
        let buf = &graph.cache.buffers[b_idx];
        if buf.is_culled {
            continue;
        }
        let Some(final_state) = buf.final_state() else {
            continue;
        };
        if final_state == ResourceStateFlags::UNDEFINED {
            continue;
        }
        let old = buf_trackers[b_idx];
        if old != final_state {
            graph.cache.epilogue_barriers.push(RgBarrier {
                pass_id: u16::MAX,
                resource: ResourceRef::Buffer(b_idx as u16),
                kind: BarrierKind::Transition,
                old_state: old,
                new_state: final_state,
                subresource: SubresourceRange::ALL,
                alias_prev_resource: None,
            });
        }
    }
}

fn look_ahead_merge_reads<Env>(
    graph: &RenderGraph<'_, Env>,
    alive_passes: &[u16],
    cur_order: usize,
    resource: ResourceRef,
    subresource: SubresourceRange,
    mut merged: ResourceStateFlags,
    is_depth: bool,
) -> ResourceStateFlags {
    let base_layout = match resource {
        ResourceRef::Texture(_) => merged.layout_group(is_depth).ok(),
        ResourceRef::Buffer(_) => None,
    };

    for &future_pid in &alive_passes[cur_order + 1..] {
        let range = graph.passes[future_pid as usize].accesses.clone();
        for acc in &graph.cache.accesses[range.start as usize..range.end as usize] {
            if acc.resource != resource {
                continue;
            }
            if acc.required_state.has_write() {
                return merged;
            }
            if acc.subresource != subresource {
                continue;
            }
            let candidate = merged | acc.required_state;
            match resource {
                ResourceRef::Texture(_) => {
                    if let (Some(base), Ok(cand_layout)) =
                        (base_layout, candidate.layout_group(is_depth))
                        && cand_layout == base
                    {
                        merged = candidate;
                    } else {
                        return merged;
                    }
                }
                ResourceRef::Buffer(_) => {
                    merged = candidate;
                }
            }
        }
    }
    merged
}

#[allow(clippy::too_many_arguments)]
fn transition_texture(
    tracker: &mut ResourceStateTracker,
    state_pool: &mut Vec<ResourceStateFlags>,
    out_barriers: &mut Vec<RgBarrier>,
    pass_id: u16,
    tex_idx: u16,
    total_mips: u16,
    total_layers: u16,
    subresource: SubresourceRange,
    new_state: ResourceStateFlags,
    allow_uav_overlap: bool,
) {
    let resource = ResourceRef::Texture(tex_idx);

    // Whole-Resource O(1) Fast Path!
    if subresource.is_whole()
        && let ResourceStateTracker::Whole(old_state) = *tracker
    {
        if old_state != new_state && !old_state.contains(new_state) {
            out_barriers.push(RgBarrier {
                pass_id,
                resource,
                kind: BarrierKind::Transition,
                old_state,
                new_state,
                subresource: SubresourceRange::ALL,
                alias_prev_resource: None,
            });
            *tracker = ResourceStateTracker::Whole(new_state);
        } else if old_state.is_uav() && new_state.is_uav() && !allow_uav_overlap {
            out_barriers.push(RgBarrier {
                pass_id,
                resource,
                kind: BarrierKind::Uav,
                old_state,
                new_state,
                subresource: SubresourceRange::ALL,
                alias_prev_resource: None,
            });
        }
        return;
    }

    // Lazy Split if currently Whole and receiving partial Mip/Layer/Aspect access.
    if let ResourceStateTracker::Whole(old_state) = *tracker {
        let aspects: u16 = if matches!(
            subresource.aspect,
            RgTextureAspect::Depth | RgTextureAspect::Stencil
        ) {
            2
        } else {
            1
        };
        let count = u32::from(total_mips) * u32::from(total_layers) * u32::from(aspects);
        let start = state_pool.len() as u32;
        state_pool.resize(state_pool.len() + count as usize, old_state);
        *tracker = ResourceStateTracker::Split {
            range: start..start + count,
            mips: total_mips,
            layers: total_layers,
            aspects,
        };
    }

    // If Split with aspects == 1 and now Depth/Stencil separate aspect arrives, upgrade to aspects == 2.
    if let ResourceStateTracker::Split {
        range,
        mips,
        layers,
        aspects,
    } = tracker
        && *aspects == 1
        && matches!(
            subresource.aspect,
            RgTextureAspect::Depth | RgTextureAspect::Stencil
        )
    {
        let old_slice = state_pool[range.start as usize..range.end as usize].to_vec();
        let new_start = state_pool.len() as u32;
        for st in old_slice {
            state_pool.push(st);
            state_pool.push(st);
        }
        let new_end = state_pool.len() as u32;
        *range = new_start..new_end;
        *aspects = 2;
        let _ = (mips, layers);
    }

    let ResourceStateTracker::Split {
        range,
        mips,
        layers,
        aspects,
    } = tracker.clone()
    else {
        unreachable!()
    };

    let (m0, mc) = subresource.resolved_mips(u32::from(mips));
    let (l0, lc) = subresource.resolved_layers(u32::from(layers));
    let asp_range: Range<u16> = match (aspects, subresource.aspect) {
        (1, _) | (_, RgTextureAspect::All) => 0..aspects,
        (2, RgTextureAspect::Depth) => 0..1,
        (2, RgTextureAspect::Stencil) => 1..2,
        _ => 0..aspects,
    };

    // Emit transitions with adjacent Mip/Layer coalescing per (aspect, old_state, kind).
    let mut pending: Vec<(u16, u16, RgTextureAspect, BarrierKind, ResourceStateFlags)> = Vec::new();
    for a in asp_range {
        let aspect_tag = if aspects == 1 {
            RgTextureAspect::All
        } else if a == 0 {
            RgTextureAspect::Depth
        } else {
            RgTextureAspect::Stencil
        };
        for l in l0..l0 + lc {
            for m in m0..m0 + mc {
                let slot = range.start as usize
                    + ((usize::from(l) * usize::from(mips) + usize::from(m))
                        * usize::from(aspects)
                        + usize::from(a));
                let old_state = state_pool[slot];
                if old_state != new_state && !old_state.contains(new_state) {
                    pending.push((m, l, aspect_tag, BarrierKind::Transition, old_state));
                    state_pool[slot] = new_state;
                } else if old_state.is_uav() && new_state.is_uav() && !allow_uav_overlap {
                    pending.push((m, l, aspect_tag, BarrierKind::Uav, old_state));
                }
            }
        }
    }

    // Coalesce contiguous mip ranges on the same layer/aspect/old_state.
    let mut i = 0;
    while i < pending.len() {
        let (base_mip, layer, aspect, kind, old_state) = pending[i];
        let mut mip_count = 1_u16;
        while i + 1 < pending.len() {
            let (nm, nl, na, nk, no) = pending[i + 1];
            if nl == layer
                && na == aspect
                && nk == kind
                && no == old_state
                && nm == base_mip + mip_count
            {
                mip_count += 1;
                i += 1;
            } else {
                break;
            }
        }
        let coalesced_sub = SubresourceRange {
            base_mip,
            mip_count: if base_mip == 0 && mip_count == mips {
                u16::MAX
            } else {
                mip_count
            },
            base_layer: layer,
            layer_count: if layer == 0 && layers == 1 {
                u16::MAX
            } else {
                1
            },
            aspect,
        };
        out_barriers.push(RgBarrier {
            pass_id,
            resource,
            kind,
            old_state,
            new_state,
            subresource: if subresource.is_whole()
                && base_mip == 0
                && mip_count == mips
                && layers == 1
                && aspects == 1
            {
                SubresourceRange::ALL
            } else {
                coalesced_sub
            },
            alias_prev_resource: None,
        });
        i += 1;
    }

    // Automatic re-fold back to Whole Fast Path if all subresources now share one uniform state.
    if subresource.is_whole() {
        let slice = &state_pool[range.start as usize..range.end as usize];
        if slice.iter().all(|&s| s == new_state) {
            *tracker = ResourceStateTracker::Whole(new_state);
        }
    }
}
