use super::RenderGraph;
use super::pass::{
    DependencyKind, DepthStencilBinding, GraphEdge, PassFlags, PassKind, RenderPassGroup,
    RendererListCullPolicy, ResourceAccessRecord, ResourceRef, SubpassNode,
};
use super::resource::{
    AccessMode, AttachmentAccess, BufferBacking, FetchKind, ResourceStateFlags, TextureBacking,
    TextureNode,
};
use crate::foundation::{Error, Result};
use crate::rhi::gpu;
use std::collections::{HashMap, HashSet, VecDeque};

pub(crate) struct CompileOutput {
    pub alive_passes: Vec<u16>,
    pub alive_renderer_lists: Vec<u16>,
    pub pass_texture_redirects: HashMap<(u16, u16), u16>,
    pub texture_export_redirects: Vec<u16>,
    pub final_texture_redirects: Vec<u16>,
}

pub(crate) fn compile_graph<Env>(
    graph: &mut RenderGraph<'_, Env>,
    caps: &gpu::Capabilities,
) -> Result<CompileOutput> {
    if let Some(err) = graph.declaration_error.take() {
        return Err(err);
    }

    let mut output = CompileOutput {
        alive_passes: Vec::new(),
        alive_renderer_lists: Vec::new(),
        pass_texture_redirects: HashMap::new(),
        texture_export_redirects: graph.texture_exports.iter().map(|(i, _)| *i).collect(),
        final_texture_redirects: (0..graph.cache.textures.len() as u16).collect(),
    };

    if graph.passes.is_empty() {
        return Ok(output);
    }

    // Step 0: Determine passes culled upfront because all of their CullPassIfEmpty renderer lists are empty.
    let empty_culled = compute_empty_list_culled_passes(graph);

    // Step 1: Validate Fetch capabilities & lower SingleLayer Fetch to Ping-Pong when needed.
    lower_framebuffer_fetch(graph, caps, &empty_culled, &mut output)?;

    // Step 2: Validate same-pass resource access legality (no overlapping incompatible read/write).
    validate_same_pass_accesses(graph)?;

    // Step 3: Build RAW / WAR / WAW dependency edges in declaration order (skipping empty-culled passes
    // so ReadModifyWrite chains stay connected across culled overlay passes).
    build_dependencies(graph, &empty_culled)?;

    // Step 4: Reverse flood-fill culling from NeverCull & External/Extracted writers + collect alive renderer lists.
    let (alive_passes, alive_renderer_lists) = cull_dead_passes(graph, &empty_culled);
    output.alive_passes = alive_passes.clone();
    output.alive_renderer_lists = alive_renderer_lists;

    // Step 5: Merge adjacent same-RT raster passes & group multi-subpass chains, then lower if !native_subpasses.
    group_and_lower_render_passes(graph, &alive_passes, caps);

    // Step 6: Compute resource lifetimes, deduce RHI usage flags, auto-derive LoadOp/StoreOp & Memoryless.
    compute_lifetimes_and_mobile_opts(graph, &alive_passes, caps);

    Ok(output)
}

fn compute_empty_list_culled_passes<Env>(graph: &RenderGraph<'_, Env>) -> Vec<bool> {
    graph
        .passes
        .iter()
        .map(|pass| {
            if pass.flags.contains(PassFlags::NEVER_CULL) {
                return false;
            }
            let refs = &graph.cache.pass_renderer_lists
                [pass.renderer_lists.start as usize..pass.renderer_lists.end as usize];
            let mut has_keep_alive = false;
            let mut has_cullable = false;
            let mut any_non_empty = false;
            for r in refs {
                match r.policy {
                    RendererListCullPolicy::KeepPassIfEmpty => {
                        has_keep_alive = true;
                    }
                    RendererListCullPolicy::CullPassIfEmpty => {
                        has_cullable = true;
                        if graph
                            .cache
                            .renderer_lists
                            .get(r.list_id as usize)
                            .is_some_and(|node| node.item_count > 0)
                        {
                            any_non_empty = true;
                        }
                    }
                }
            }
            !has_keep_alive && has_cullable && !any_non_empty
        })
        .collect()
}

fn lower_framebuffer_fetch<Env>(
    graph: &mut RenderGraph<'_, Env>,
    caps: &gpu::Capabilities,
    empty_culled: &[bool],
    output: &mut CompileOutput,
) -> Result<()> {
    let orig_tex_count = graph.cache.textures.len();
    let mut remap: Vec<u16> = (0..orig_tex_count as u16).collect();
    let mut had_any_lowering = false;

    for pass_idx in 0..graph.passes.len() {
        if empty_culled[pass_idx] {
            continue;
        }
        let pass_id = graph.passes[pass_idx].id;
        let pass_name = graph.passes[pass_idx].name.clone();
        let access_range = graph.passes[pass_idx].accesses.clone();

        // Record redirects for this pass BEFORE any new ping-pong created by this pass.
        if had_any_lowering {
            for a_idx in access_range.start..access_range.end {
                let rec = &mut graph.cache.accesses[a_idx as usize];
                if let ResourceRef::Texture(orig) = rec.resource {
                    let mapped = remap.get(orig as usize).copied().unwrap_or(orig);
                    if mapped != orig {
                        output.pass_texture_redirects.insert((pass_id, orig), mapped);
                        rec.resource = ResourceRef::Texture(mapped);
                    }
                }
            }
            if let PassKind::Raster {
                color_targets,
                input_attachments,
                depth_target,
            } = &mut graph.passes[pass_idx].kind
            {
                for ct in &mut graph.cache.color_targets
                    [color_targets.start as usize..color_targets.end as usize]
                {
                    if let Some(&m) = remap.get(ct.texture as usize) {
                        ct.texture = m;
                    }
                    if let Some(res) = ct.resolve_target.as_mut()
                        && let Some(&m) = remap.get(*res as usize)
                    {
                        *res = m;
                    }
                }
                for ia in &mut graph.cache.input_attachments
                    [input_attachments.start as usize..input_attachments.end as usize]
                {
                    if let Some(&m) = remap.get(ia.texture as usize) {
                        ia.texture = m;
                    }
                }
                if let Some(dt) = depth_target.as_mut()
                    && let Some(&m) = remap.get(dt.texture as usize)
                {
                    dt.texture = m;
                }
            }
        }

        // Inspect color targets for FetchReadWrite.
        let color_range = match &graph.passes[pass_idx].kind {
            PassKind::Raster { color_targets, .. } => color_targets.clone(),
            _ => continue,
        };

        for ct_idx in color_range.start..color_range.end {
            let access = graph.cache.color_targets[ct_idx as usize].access;
            let AttachmentAccess::FetchReadWrite(kind) = access else {
                continue;
            };
            if caps.framebuffer_fetch {
                continue;
            }
            match kind {
                FetchKind::OrderedOverlap => {
                    return Err(Error(format!(
                        "pass '{pass_name}' uses FetchKind::OrderedOverlap which requires hardware framebuffer_fetch"
                    )));
                }
                FetchKind::SingleLayer => {
                    had_any_lowering = true;
                    let src_idx = graph.cache.color_targets[ct_idx as usize].texture;
                    let src_desc = graph.cache.textures[src_idx as usize].desc();
                    let src_name = graph.cache.textures[src_idx as usize].name.clone();
                    let dst_idx = graph.cache.textures.len() as u16;

                    // If src was marked Extracted, transfer extraction ownership to dst_idx.
                    let dst_backing = match &graph.cache.textures[src_idx as usize].backing {
                        TextureBacking::Extracted {
                            desc,
                            deduced_usage,
                            final_state,
                            target,
                        } => {
                            let extracted = TextureBacking::Extracted {
                                desc: *desc,
                                deduced_usage: *deduced_usage,
                                final_state: *final_state,
                                target: *target,
                            };
                            graph.cache.textures[src_idx as usize].backing =
                                TextureBacking::Transient {
                                    desc: *desc,
                                    deduced_usage: desc.extra_usage,
                                };
                            extracted
                        }
                        _ => TextureBacking::Transient {
                            desc: src_desc,
                            deduced_usage: src_desc.extra_usage,
                        },
                    };
                    let dst_is_culled = !matches!(dst_backing, TextureBacking::Extracted { .. });
                    graph.cache.textures.push(TextureNode {
                        name: format!("{src_name}_fetch_pp"),
                        backing: dst_backing,
                        first_use_pass: u32::MAX,
                        last_use_pass: 0,
                        first_rp_group: u32::MAX,
                        last_rp_group: 0,
                        is_culled: dst_is_culled,
                        has_written: false,
                        memoryless_eligible: false,
                        is_memoryless: false,
                        pool_slot_id: None,
                        physical_texture: None,
                        physical_view: None,
                        ping_pong_source: Some(src_idx),
                    });
                    remap.push(dst_idx);
                    // Point every original alias that currently resolved to src_idx forward to dst_idx.
                    for slot in &mut remap[..dst_idx as usize] {
                        if *slot == src_idx {
                            *slot = dst_idx;
                        }
                    }

                    // Rewrite this pass's color target to write dst_idx while reading src_idx via SHADER_READ_PS.
                    let ct = &mut graph.cache.color_targets[ct_idx as usize];
                    ct.texture = dst_idx;
                    ct.fetch_source_texture = Some(src_idx);
                    ct.access = AttachmentAccess::WriteOverwrite;
                    ct.resolved_load = gpu::LoadOp::DontCare;

                    // Rewrite the pass's access records: keep pass accesses contiguous by appending dst write
                    // and turning the existing fetch record into the SRV read of src_idx.
                    let mut extra_writes = Vec::new();
                    for a_idx in access_range.start..access_range.end {
                        let rec = &mut graph.cache.accesses[a_idx as usize];
                        if rec.resource == ResourceRef::Texture(src_idx)
                            && rec.required_state == ResourceStateFlags::COLOR_ATTACHMENT_FETCH_RW
                        {
                            rec.required_state = ResourceStateFlags::SHADER_READ_PS;
                            rec.mode = AccessMode::Read;
                            rec.is_attachment = false;
                            rec.attachment_color_load = None;
                            rec.attachment_store = None;
                            extra_writes.push(ResourceAccessRecord {
                                pass_id,
                                resource: ResourceRef::Texture(dst_idx),
                                subresource: rec.subresource,
                                required_state: ResourceStateFlags::COLOR_ATTACHMENT_WRITE,
                                mode: AccessMode::Write,
                                is_attachment: true,
                                attachment_color_load: Some(gpu::LoadOp::DontCare),
                                attachment_depth_load: None,
                                attachment_store: Some(gpu::StoreOp::Store),
                                load_opt_dont_care: true,
                                store_opt_discard: false,
                            });
                        }
                    }
                    if !extra_writes.is_empty() {
                        // Rebuild this pass's contiguous access slice at the tail of cache.accesses.
                        let old_start = graph.passes[pass_idx].accesses.start as usize;
                        let old_end = graph.passes[pass_idx].accesses.end as usize;
                        let new_start = graph.cache.accesses.len() as u32;
                        let cloned: Vec<_> = graph.cache.accesses[old_start..old_end].to_vec();
                        graph.cache.accesses.extend(cloned);
                        graph.cache.accesses.extend(extra_writes);
                        let new_end = graph.cache.accesses.len() as u32;
                        graph.passes[pass_idx].accesses = new_start..new_end;
                    }
                }
            }
        }
    }

    if had_any_lowering {
        for (slot, (orig_idx, _)) in output
            .texture_export_redirects
            .iter_mut()
            .zip(&graph.texture_exports)
        {
            *slot = remap.get(*orig_idx as usize).copied().unwrap_or(*orig_idx);
        }
        output.final_texture_redirects = remap;
    }
    Ok(())
}

fn validate_same_pass_accesses<Env>(graph: &RenderGraph<'_, Env>) -> Result<()> {
    for pass in &graph.passes {
        let slice = &graph.cache.accesses[pass.accesses.start as usize..pass.accesses.end as usize];
        for i in 0..slice.len() {
            let a = &slice[i];
            for b in &slice[i + 1..] {
                if a.resource != b.resource {
                    continue;
                }
                match a.resource {
                    ResourceRef::Texture(tex_idx) => {
                        let desc = graph.cache.textures[tex_idx as usize].desc();
                        if !a.subresource.overlaps(b.subresource, desc.mip_levels, desc.size[2]) {
                            continue;
                        }
                        let combined = a.required_state | b.required_state;
                        if let Err(reason) = combined.layout_group(desc.is_depth_format()) {
                            return Err(Error(format!(
                                "pass '{}' has conflicting accesses on texture '{}': {reason}",
                                pass.name, graph.cache.textures[tex_idx as usize].name
                            )));
                        }
                    }
                    ResourceRef::Buffer(buf_idx) => {
                        let combined = a.required_state | b.required_state;
                        if combined.has_write()
                            && !combined.is_uav()
                            && a.required_state != b.required_state
                        {
                            return Err(Error(format!(
                                "pass '{}' has conflicting read/write accesses on buffer '{}'",
                                pass.name, graph.cache.buffers[buf_idx as usize].name
                            )));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Default, Clone)]
struct DepState {
    last_writer: Option<u16>,
    readers: Vec<u16>,
}

fn build_dependencies<Env>(graph: &mut RenderGraph<'_, Env>, empty_culled: &[bool]) -> Result<()> {
    // Keyed by (ResourceRef, subresource) when subresource-level tracking is used, or ALL.
    let mut tex_uses_subresource = vec![false; graph.cache.textures.len()];
    for acc in &graph.cache.accesses {
        if let ResourceRef::Texture(idx) = acc.resource
            && !acc.subresource.is_whole()
        {
            tex_uses_subresource[idx as usize] = true;
        }
    }

    let mut whole_tex_state = vec![DepState::default(); graph.cache.textures.len()];
    let mut split_tex_state: HashMap<(u16, u16, u16, u8), DepState> = HashMap::new();
    let mut buf_state = vec![DepState::default(); graph.cache.buffers.len()];
    let mut seen_edges: HashSet<(u16, u16, ResourceRef, DependencyKind)> = HashSet::new();

    for pass_idx in 0..graph.passes.len() {
        if empty_culled[pass_idx] {
            continue;
        }
        let pass_id = graph.passes[pass_idx].id;
        let pass_name = graph.passes[pass_idx].name.clone();
        let range = graph.passes[pass_idx].accesses.clone();
        let mut new_edges = Vec::new();

        for a_idx in range.start..range.end {
            let acc = graph.cache.accesses[a_idx as usize].clone();
            match acc.resource {
                ResourceRef::Texture(tex_idx) => {
                    let is_transient = graph.cache.textures[tex_idx as usize].is_transient();
                    let tex_name = graph.cache.textures[tex_idx as usize].name.clone();
                    if !tex_uses_subresource[tex_idx as usize] {
                        let st = &mut whole_tex_state[tex_idx as usize];
                        apply_dep(
                            st,
                            pass_id,
                            &pass_name,
                            &tex_name,
                            acc.resource,
                            acc.mode,
                            is_transient,
                            graph.cache.strict_validation,
                            &mut new_edges,
                        )?;
                        if matches!(acc.mode, AccessMode::Write | AccessMode::ReadWrite) {
                            graph.cache.textures[tex_idx as usize].has_written = true;
                        }
                    } else {
                        let desc = graph.cache.textures[tex_idx as usize].desc();
                        let (m0, mc) = acc.subresource.resolved_mips(desc.mip_levels);
                        let (l0, lc) = acc.subresource.resolved_layers(desc.size[2]);
                        let aspects: &[u8] = match acc.subresource.aspect {
                            super::handle::RgTextureAspect::All => &[0, 1],
                            super::handle::RgTextureAspect::Depth => &[0],
                            super::handle::RgTextureAspect::Stencil => &[1],
                        };
                        for m in m0..m0 + mc {
                            for l in l0..l0 + lc {
                                for &asp in aspects {
                                    let st = split_tex_state
                                        .entry((tex_idx, m, l, asp))
                                        .or_default();
                                    apply_dep(
                                        st,
                                        pass_id,
                                        &pass_name,
                                        &tex_name,
                                        acc.resource,
                                        acc.mode,
                                        is_transient,
                                        graph.cache.strict_validation,
                                        &mut new_edges,
                                    )?;
                                }
                            }
                        }
                        if matches!(acc.mode, AccessMode::Write | AccessMode::ReadWrite) {
                            graph.cache.textures[tex_idx as usize].has_written = true;
                        }
                    }
                }
                ResourceRef::Buffer(buf_idx) => {
                    let is_transient = graph.cache.buffers[buf_idx as usize].is_transient();
                    let buf_name = graph.cache.buffers[buf_idx as usize].name.clone();
                    let st = &mut buf_state[buf_idx as usize];
                    apply_dep(
                        st,
                        pass_id,
                        &pass_name,
                        &buf_name,
                        acc.resource,
                        acc.mode,
                        is_transient,
                        graph.cache.strict_validation,
                        &mut new_edges,
                    )?;
                    if matches!(acc.mode, AccessMode::Write | AccessMode::ReadWrite) {
                        graph.cache.buffers[buf_idx as usize].has_written = true;
                    }
                }
            }
        }

        for edge in new_edges {
            if seen_edges.insert((edge.from_pass, edge.to_pass, edge.resource, edge.kind)) {
                graph.cache.edges.push(edge);
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_dep(
    st: &mut DepState,
    pass_id: u16,
    pass_name: &str,
    res_name: &str,
    resource: ResourceRef,
    mode: AccessMode,
    is_transient: bool,
    strict_validation: bool,
    out_edges: &mut Vec<GraphEdge>,
) -> Result<()> {
    match mode {
        AccessMode::Read => {
            if st.last_writer.is_none() && is_transient && strict_validation {
                return Err(Error(format!(
                    "pass '{pass_name}' reads uninitialized transient resource '{res_name}'"
                )));
            }
            if let Some(w) = st.last_writer
                && w != pass_id
            {
                out_edges.push(GraphEdge {
                    from_pass: w,
                    to_pass: pass_id,
                    resource,
                    kind: DependencyKind::Raw,
                });
            }
            if !st.readers.contains(&pass_id) {
                st.readers.push(pass_id);
            }
        }
        AccessMode::Write => {
            if !st.readers.is_empty() {
                for &r in &st.readers {
                    if r != pass_id {
                        out_edges.push(GraphEdge {
                            from_pass: r,
                            to_pass: pass_id,
                            resource,
                            kind: DependencyKind::War,
                        });
                    }
                }
                st.readers.clear();
            } else if let Some(w) = st.last_writer
                && w != pass_id
            {
                out_edges.push(GraphEdge {
                    from_pass: w,
                    to_pass: pass_id,
                    resource,
                    kind: DependencyKind::Waw,
                });
            }
            st.last_writer = Some(pass_id);
        }
        AccessMode::ReadWrite => {
            if let Some(w) = st.last_writer
                && w != pass_id
            {
                out_edges.push(GraphEdge {
                    from_pass: w,
                    to_pass: pass_id,
                    resource,
                    kind: DependencyKind::Raw,
                });
            }
            for &r in &st.readers {
                if r != pass_id {
                    out_edges.push(GraphEdge {
                        from_pass: r,
                        to_pass: pass_id,
                        resource,
                        kind: DependencyKind::War,
                    });
                }
            }
            st.readers.clear();
            st.last_writer = Some(pass_id);
        }
    }
    Ok(())
}

fn cull_dead_passes<Env>(
    graph: &mut RenderGraph<'_, Env>,
    empty_culled: &[bool],
) -> (Vec<u16>, Vec<u16>) {
    let pass_count = graph.passes.len();
    let mut alive = vec![false; pass_count];
    let mut queue = VecDeque::new();

    for (idx, pass) in graph.passes.iter().enumerate() {
        if empty_culled[idx] {
            continue;
        }
        let mut is_root = pass.flags.contains(PassFlags::NEVER_CULL);
        if !is_root {
            let slice =
                &graph.cache.accesses[pass.accesses.start as usize..pass.accesses.end as usize];
            for acc in slice {
                if !matches!(acc.mode, AccessMode::Write | AccessMode::ReadWrite) {
                    continue;
                }
                let ext = match acc.resource {
                    ResourceRef::Texture(t) => graph.cache.textures[t as usize].is_external_or_extracted(),
                    ResourceRef::Buffer(b) => graph.cache.buffers[b as usize].is_external_or_extracted(),
                };
                if ext {
                    is_root = true;
                    break;
                }
            }
        }
        if is_root {
            alive[idx] = true;
            queue.push_back(idx as u16);
        }
    }

    // Only true data dependencies (RAW) propagate liveness backwards.
    // WAR and WAW are ordering constraints between live passes and must never resurrect
    // unconsumed readers (such as an unused OpaqueSnapshot) or completely overwritten writers.
    let mut incoming: Vec<Vec<u16>> = vec![Vec::new(); pass_count];
    for edge in &graph.cache.edges {
        if edge.kind == DependencyKind::Raw {
            incoming[edge.to_pass as usize].push(edge.from_pass);
        }
    }

    while let Some(cur) = queue.pop_front() {
        for &pred in &incoming[cur as usize] {
            if !alive[pred as usize] {
                alive[pred as usize] = true;
                queue.push_back(pred);
            }
        }
    }

    let mut alive_passes = Vec::new();
    for (idx, pass) in graph.passes.iter_mut().enumerate() {
        pass.is_culled = !alive[idx];
        if alive[idx] {
            pass.exec_order = alive_passes.len() as u32;
            alive_passes.push(pass.id);
        }
    }

    // Mark resources & non-empty renderer lists referenced by alive passes as live.
    for &pid in &alive_passes {
        let range = graph.passes[pid as usize].accesses.clone();
        for acc in &graph.cache.accesses[range.start as usize..range.end as usize] {
            match acc.resource {
                ResourceRef::Texture(t) => graph.cache.textures[t as usize].is_culled = false,
                ResourceRef::Buffer(b) => graph.cache.buffers[b as usize].is_culled = false,
            }
        }
        let lr = graph.passes[pid as usize].renderer_lists.clone();
        for lref in &graph.cache.pass_renderer_lists[lr.start as usize..lr.end as usize] {
            if let Some(node) = graph.cache.renderer_lists.get_mut(lref.list_id as usize)
                && node.item_count > 0
            {
                node.is_culled = false;
            }
        }
    }
    let alive_renderer_lists = graph
        .cache
        .renderer_lists
        .iter()
        .filter(|n| !n.is_culled && n.item_count > 0)
        .map(|n| n.id)
        .collect();
    (alive_passes, alive_renderer_lists)
}

fn group_and_lower_render_passes<Env>(
    graph: &mut RenderGraph<'_, Env>,
    alive_passes: &[u16],
    caps: &gpu::Capabilities,
) {
    struct DraftGroup {
        pass_ids: Vec<u16>,
        subpasses: Vec<Vec<u16>>, // list of pass_ids per subpass
        color_range: std::ops::Range<u32>,
        depth_target: Option<DepthStencilBinding>,
        lowered_from_subpass: bool,
    }

    let mut drafts: Vec<DraftGroup> = Vec::new();
    let disable_merging = graph.cache.immediate_mode;

    for &pid in alive_passes {
        let PassKind::Raster {
            color_targets,
            input_attachments,
            depth_target,
        } = &graph.passes[pid as usize].kind
        else {
            continue;
        };
        let color_targets = color_targets.clone();
        let input_attachments = input_attachments.clone();
        let depth_target = depth_target.clone();

        let mut merged = false;
        if !disable_merging
            && let Some(prev) = drafts.last_mut()
            && prev
                .pass_ids
                .last()
                .is_some_and(|&last_pid| graph.passes[last_pid as usize].exec_order + 1 == graph.passes[pid as usize].exec_order)
        {
            let prev_colors =
                &graph.cache.color_targets[prev.color_range.start as usize..prev.color_range.end as usize];
            let cur_colors =
                &graph.cache.color_targets[color_targets.start as usize..color_targets.end as usize];

            // Condition 1..5 for Same-RT merge into current Subpass:
            let same_colors = prev_colors.len() == cur_colors.len()
                && prev_colors.iter().zip(cur_colors).all(|(a, b)| {
                    a.slot == b.slot
                        && a.texture == b.texture
                        && a.subresource == b.subresource
                        && a.resolve_target == b.resolve_target
                });
            let same_depth = match (&prev.depth_target, &depth_target) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    a.texture == b.texture
                        && a.subresource == b.subresource
                        // Do not merge ReadOnly-depth-first with Write-depth-second (wgpu single depth_ops),
                        // whereas Write-depth followed by ReadOnly-depth (without sampling depth as SRV) is safe!
                        && !(a.access.is_none() && b.access.is_some())
                        && !(a.stencil_access.is_none() && b.stencil_access.is_some())
                }
                _ => false,
            };
            let no_clear_on_cur = cur_colors
                .iter()
                .all(|c| !matches!(c.access, AttachmentAccess::WriteClear(_)))
                && depth_target.as_ref().is_none_or(|d| {
                    !matches!(d.access, Some(AttachmentAccess::WriteClear(_)))
                        && !matches!(d.stencil_access, Some(AttachmentAccess::WriteClear(_)))
                });
            let cur_has_inputs = input_attachments.start < input_attachments.end;

            let attachment_set: HashSet<u16> = prev_colors
                .iter()
                .map(|c| c.texture)
                .chain(prev.depth_target.as_ref().map(|d| d.texture))
                .collect();

            // Check no non-attachment access on any group attachment by cur pass
            let cur_accesses = &graph.cache.accesses
                [graph.passes[pid as usize].accesses.start as usize..graph.passes[pid as usize].accesses.end as usize];
            let no_non_att_access = cur_accesses.iter().all(|acc| match acc.resource {
                ResourceRef::Texture(t) if attachment_set.contains(&t) => acc.is_attachment,
                _ => true,
            });

            // Barrier Hoist check: cur pass cannot depend on a non-attachment resource written by any pass in prev group.
            let hoist_ok = !graph.cache.edges.iter().any(|edge| {
                edge.to_pass == pid
                    && prev.pass_ids.contains(&edge.from_pass)
                    && !matches!(edge.resource, ResourceRef::Texture(t) if attachment_set.contains(&t))
            });

            if same_colors && same_depth && no_clear_on_cur && !cur_has_inputs && no_non_att_access && hoist_ok {
                prev.pass_ids.push(pid);
                if let Some(sp) = prev.subpasses.last_mut() {
                    sp.push(pid);
                }
                merged = true;
            } else if cur_has_inputs && hoist_ok {
                // Check multi-subpass merge: cur reads an InputAttachment produced by prev group!
                let cur_inputs = &graph.cache.input_attachments
                    [input_attachments.start as usize..input_attachments.end as usize];
                let reads_group_output = cur_inputs
                    .iter()
                    .all(|ia| attachment_set.contains(&ia.texture));
                if reads_group_output {
                    prev.pass_ids.push(pid);
                    prev.subpasses.push(vec![pid]);
                    merged = true;
                }
            }
        }

        if !merged {
            drafts.push(DraftGroup {
                pass_ids: vec![pid],
                subpasses: vec![vec![pid]],
                color_range: color_targets,
                depth_target,
                lowered_from_subpass: false,
            });
        }
    }

    // Single-Pipeline Lowering: if !caps.native_subpasses, expand any multi-subpass group into sequential physical RPs.
    let mut final_groups: Vec<DraftGroup> = Vec::with_capacity(drafts.len());
    for group in drafts {
        if group.subpasses.len() > 1 && !caps.native_subpasses {
            for sp_passes in group.subpasses {
                let first_pid = sp_passes[0];
                let (color_range, depth_target) = match &graph.passes[first_pid as usize].kind {
                    PassKind::Raster {
                        color_targets,
                        depth_target,
                        ..
                    } => (color_targets.clone(), depth_target.clone()),
                    _ => unreachable!(),
                };
                // Lower INPUT_ATTACHMENT accesses inside this split subpass to SHADER_READ_PS!
                for &pid in &sp_passes {
                    if let PassKind::Raster {
                        input_attachments, ..
                    } = &graph.passes[pid as usize].kind
                    {
                        for ia in &mut graph.cache.input_attachments
                            [input_attachments.start as usize..input_attachments.end as usize]
                        {
                            ia.lowered_to_sampled = true;
                        }
                    }
                    let range = graph.passes[pid as usize].accesses.clone();
                    for acc in &mut graph.cache.accesses[range.start as usize..range.end as usize] {
                        if acc.required_state == ResourceStateFlags::INPUT_ATTACHMENT {
                            acc.required_state = ResourceStateFlags::SHADER_READ_PS;
                            acc.is_attachment = false;
                        }
                    }
                }
                final_groups.push(DraftGroup {
                    pass_ids: sp_passes.clone(),
                    subpasses: vec![sp_passes],
                    color_range,
                    depth_target,
                    lowered_from_subpass: true,
                });
            }
        } else {
            final_groups.push(group);
        }
    }

    // Materialize into flat RenderGraphCache::rp_groups & subpasses.
    for group in final_groups {
        let rp_group_id = graph.cache.rp_groups.len() as u32;
        let subpass_start = graph.cache.subpasses.len() as u32;
        let first_pass = graph.passes[group.pass_ids[0] as usize].exec_order;
        let pass_count = group.pass_ids.len() as u32;

        for (sp_idx, sp_passes) in group.subpasses.iter().enumerate() {
            let sp_first = graph.passes[sp_passes[0] as usize].exec_order;
            let mut input_count = 0_u16;
            for &pid in sp_passes {
                let p = &mut graph.passes[pid as usize];
                p.rp_group_id = Some(rp_group_id);
                p.subpass_index = sp_idx as u16;
                if let PassKind::Raster {
                    input_attachments, ..
                } = &p.kind
                {
                    input_count =
                        input_count.saturating_add((input_attachments.end - input_attachments.start) as u16);
                }
            }
            graph.cache.subpasses.push(SubpassNode {
                rp_group_id,
                subpass_index: sp_idx as u16,
                first_pass: sp_first,
                pass_count: sp_passes.len() as u32,
                input_attachment_count: input_count,
            });
        }
        let subpass_end = graph.cache.subpasses.len() as u32;
        graph.cache.rp_groups.push(RenderPassGroup {
            first_pass,
            pass_count,
            subpasses: subpass_start..subpass_end,
            color_targets: group.color_range,
            depth_target: group.depth_target,
            lowered_from_subpass: group.lowered_from_subpass,
        });
    }
}

fn compute_lifetimes_and_mobile_opts<Env>(
    graph: &mut RenderGraph<'_, Env>,
    alive_passes: &[u16],
    caps: &gpu::Capabilities,
) {
    // 1. Lifetimes & deduced usage flags
    for &pid in alive_passes {
        let order = graph.passes[pid as usize].exec_order;
        let rp_group = graph.passes[pid as usize].rp_group_id;
        let range = graph.passes[pid as usize].accesses.clone();
        for a_idx in range.start..range.end {
            let acc = &graph.cache.accesses[a_idx as usize];
            match acc.resource {
                ResourceRef::Texture(t_idx) => {
                    let node = &mut graph.cache.textures[t_idx as usize];
                    node.first_use_pass = node.first_use_pass.min(order);
                    node.last_use_pass = node.last_use_pass.max(order);
                    if let Some(gid) = rp_group {
                        node.first_rp_group = node.first_rp_group.min(gid);
                        node.last_rp_group = node.last_rp_group.max(gid);
                    } else {
                        // Non-raster pass access invalidates single-RP enclosure.
                        node.first_rp_group = 0;
                        node.last_rp_group = u32::MAX;
                    }
                    let u = acc.required_state.to_texture_usage();
                    match &mut node.backing {
                        TextureBacking::Transient { deduced_usage, .. }
                        | TextureBacking::Extracted { deduced_usage, .. } => *deduced_usage |= u,
                        TextureBacking::External { .. } => {}
                    }
                }
                ResourceRef::Buffer(b_idx) => {
                    let node = &mut graph.cache.buffers[b_idx as usize];
                    node.first_use_pass = node.first_use_pass.min(order);
                    node.last_use_pass = node.last_use_pass.max(order);
                    let u = acc.required_state.to_buffer_usage();
                    match &mut node.backing {
                        BufferBacking::Transient { deduced_usage, .. }
                        | BufferBacking::Extracted { deduced_usage, .. } => *deduced_usage |= u,
                        BufferBacking::External { .. } => {}
                    }
                }
            }
        }
    }

    // Track per-texture final attachment load/store to evaluate Memoryless condition 4.
    let mut tex_att_no_load = vec![false; graph.cache.textures.len()];
    let mut tex_att_discarded = vec![false; graph.cache.textures.len()];

    // 2. Auto-derive LoadOp & StoreOp on every physical RenderPassGroup (and multi-subpass internal attachments).
    let allow_dont_care = caps.load_op_dont_care;
    let rp_count = graph.cache.rp_groups.len();
    for gid in 0..rp_count {
        let color_range = graph.cache.rp_groups[gid].color_targets.clone();
        for ct_idx in color_range.start..color_range.end {
            let ct = &mut graph.cache.color_targets[ct_idx as usize];
            let tex_idx = ct.texture as usize;
            let tex = &graph.cache.textures[tex_idx];
            let is_transient = tex.is_transient();
            let first_group = tex.first_rp_group == gid as u32;
            let last_group = tex.last_rp_group == gid as u32 && tex.last_use_pass < u32::MAX;

            // LoadOp
            let (load, load_opt) = match ct.access {
                AttachmentAccess::WriteClear(c) => (gpu::LoadOp::Clear(c), false),
                AttachmentAccess::WriteOverwrite => {
                    if allow_dont_care {
                        (gpu::LoadOp::DontCare, true)
                    } else {
                        (gpu::LoadOp::Load, false)
                    }
                }
                AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => {
                    if is_transient && first_group && allow_dont_care {
                        (gpu::LoadOp::DontCare, true)
                    } else {
                        (gpu::LoadOp::Load, false)
                    }
                }
            };
            ct.resolved_load = load;
            ct.load_opt_dont_care = load_opt;

            // StoreOp: discard if transient and no consumer after this physical RenderPassGroup
            // (naturally handles MSAA color targets when only resolve_target is consumed downstream!).
            let discard = is_transient && last_group;
            ct.resolved_store = if discard {
                gpu::StoreOp::Discard
            } else {
                gpu::StoreOp::Store
            };
            ct.store_opt_discard = discard;

            tex_att_no_load[tex_idx] = !matches!(load, gpu::LoadOp::Load);
            tex_att_discarded[tex_idx] = discard;
        }

        if let Some(dt) = graph.cache.rp_groups[gid].depth_target.as_mut() {
            let tex_idx = dt.texture as usize;
            let tex = &graph.cache.textures[tex_idx];
            let is_transient = tex.is_transient();
            let first_group = tex.first_rp_group == gid as u32;
            let last_group = tex.last_rp_group == gid as u32 && tex.last_use_pass < u32::MAX;

            if let Some(access) = dt.access {
                let (load, load_opt) = match access {
                    AttachmentAccess::WriteClear(d) => (gpu::LoadOp::Clear(d), false),
                    AttachmentAccess::WriteOverwrite => {
                        if allow_dont_care {
                            (gpu::LoadOp::DontCare, true)
                        } else {
                            (gpu::LoadOp::Load, false)
                        }
                    }
                    AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => {
                        if is_transient && first_group && allow_dont_care {
                            (gpu::LoadOp::DontCare, true)
                        } else {
                            (gpu::LoadOp::Load, false)
                        }
                    }
                };
                let discard = is_transient && last_group;
                let store = if discard {
                    gpu::StoreOp::Discard
                } else {
                    gpu::StoreOp::Store
                };
                dt.resolved_ops = Some((load, store));
                dt.load_opt_dont_care = load_opt;
                dt.store_opt_discard = discard;

                tex_att_no_load[tex_idx] = !matches!(load, gpu::LoadOp::Load);
                tex_att_discarded[tex_idx] = discard;
            } else {
                dt.resolved_ops = None;
            }

            if let Some(s_access) = dt.stencil_access {
                let load = match s_access {
                    AttachmentAccess::WriteClear(v) => gpu::LoadOp::Clear(v),
                    AttachmentAccess::WriteOverwrite => {
                        if allow_dont_care {
                            gpu::LoadOp::DontCare
                        } else {
                            gpu::LoadOp::Load
                        }
                    }
                    AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => {
                        if is_transient && first_group && allow_dont_care {
                            gpu::LoadOp::DontCare
                        } else {
                            gpu::LoadOp::Load
                        }
                    }
                };
                let discard = is_transient && last_group;
                let store = if discard {
                    gpu::StoreOp::Discard
                } else {
                    gpu::StoreOp::Store
                };
                dt.resolved_stencil_ops = Some((load, store));
                if dt.access.is_none() {
                    tex_att_no_load[tex_idx] = !matches!(load, gpu::LoadOp::Load);
                    tex_att_discarded[tex_idx] = discard;
                } else {
                    tex_att_no_load[tex_idx] &= !matches!(load, gpu::LoadOp::Load);
                    tex_att_discarded[tex_idx] &= discard;
                }
            } else {
                dt.resolved_stencil_ops = None;
            }
        }
    }

    // Also inspect passes belonging to secondary subpasses inside a native multi-subpass group so
    // their attachments' Load/Store & Memoryless status are accurately derived too.
    for &pid in alive_passes {
        let Some(gid) = graph.passes[pid as usize].rp_group_id else {
            continue;
        };
        let sp_idx = graph.passes[pid as usize].subpass_index;
        if sp_idx == 0 {
            continue;
        }
        let color_range = match &graph.passes[pid as usize].kind {
            PassKind::Raster { color_targets, .. } => color_targets.clone(),
            _ => continue,
        };
        for ct_idx in color_range.start..color_range.end {
            let ct = &mut graph.cache.color_targets[ct_idx as usize];
            let tex_idx = ct.texture as usize;
            let tex = &graph.cache.textures[tex_idx];
            let is_transient = tex.is_transient();
            let first_group = tex.first_rp_group == gid;
            let last_group = tex.last_rp_group == gid && tex.last_use_pass < u32::MAX;
            let (load, load_opt) = match ct.access {
                AttachmentAccess::WriteClear(c) => (gpu::LoadOp::Clear(c), false),
                AttachmentAccess::WriteOverwrite => {
                    if allow_dont_care {
                        (gpu::LoadOp::DontCare, true)
                    } else {
                        (gpu::LoadOp::Load, false)
                    }
                }
                AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => {
                    if is_transient && first_group && allow_dont_care {
                        (gpu::LoadOp::DontCare, true)
                    } else {
                        (gpu::LoadOp::Load, false)
                    }
                }
            };
            let discard = is_transient && last_group;
            ct.resolved_load = load;
            ct.load_opt_dont_care = load_opt;
            ct.resolved_store = if discard {
                gpu::StoreOp::Discard
            } else {
                gpu::StoreOp::Store
            };
            ct.store_opt_discard = discard;
            tex_att_no_load[tex_idx] = !matches!(load, gpu::LoadOp::Load);
            tex_att_discarded[tex_idx] = discard;
        }
    }

    // Propagate resolved Load/Store back to ResourceAccessRecord for snapshot/visualization.
    for &pid in alive_passes {
        let Some(gid) = graph.passes[pid as usize].rp_group_id else {
            continue;
        };
        let color_range = graph.cache.rp_groups[gid as usize].color_targets.clone();
        let depth_opt = graph.cache.rp_groups[gid as usize].depth_target.clone();
        let acc_range = graph.passes[pid as usize].accesses.clone();
        for a_idx in acc_range.start..acc_range.end {
            let acc = &mut graph.cache.accesses[a_idx as usize];
            if !acc.is_attachment {
                continue;
            }
            let ResourceRef::Texture(t_idx) = acc.resource else {
                continue;
            };
            if let Some(ct) = graph.cache.color_targets
                [color_range.start as usize..color_range.end as usize]
                .iter()
                .find(|c| c.texture == t_idx)
            {
                acc.attachment_color_load = Some(ct.resolved_load);
                acc.attachment_store = Some(ct.resolved_store);
                acc.load_opt_dont_care = ct.load_opt_dont_care;
                acc.store_opt_discard = ct.store_opt_discard;
            }
            if let Some(dt) = depth_opt.as_ref().filter(|d| d.texture == t_idx) {
                if let Some((load, store)) = dt.resolved_ops {
                    acc.attachment_depth_load = Some(load);
                    acc.attachment_store = Some(store);
                    acc.load_opt_dont_care = dt.load_opt_dont_care;
                    acc.store_opt_discard = dt.store_opt_discard;
                } else {
                    acc.attachment_depth_load = None;
                    acc.attachment_store = None;
                }
            }
        }
    }

    // 3. 5-Condition Automatic Memoryless Derivation:
    //   1) Transient (not External / Extracted)
    //   2) Enclosed within a single physical RenderPassGroup (first_rp_group == last_rp_group)
    //   3) deduced_usage == RENDER_ATTACHMENT (no SAMPLED / STORAGE / COPY_*)
    //   4) LoadOp != Load && StoreOp == Discard
    //   5) caps.transient_attachments == true
    for (idx, tex) in graph.cache.textures.iter_mut().enumerate() {
        if tex.is_culled || !tex.is_transient() {
            continue;
        }
        let enclosed_single_rp =
            tex.first_rp_group != u32::MAX && tex.first_rp_group == tex.last_rp_group;
        let usage_attachment_only = tex.deduced_usage() == gpu::TextureUsage::RENDER_ATTACHMENT;
        let ops_ok = tex_att_no_load[idx] && tex_att_discarded[idx];
        if enclosed_single_rp && usage_attachment_only && ops_ok {
            tex.memoryless_eligible = true;
            if caps.transient_attachments {
                tex.is_memoryless = true;
                if let TextureBacking::Transient { deduced_usage, .. } = &mut tex.backing {
                    *deduced_usage |= gpu::TextureUsage::TRANSIENT;
                }
            }
        }
    }
}

#[cfg(test)]
mod culling_tests {
    use super::super::tests::FakeDevice;
    use super::super::{
        AttachmentAccess, FetchKind, HistoryReuseMode, RenderGraph, RenderGraphCache,
        ResourceStateFlags, RgBufferDesc, RgCaptureMode, RgDebugSnapshot, RgHandle, RgTextureDesc,
        SubresourceRange, TextureTag,
    };
    use crate::rhi::{gfx, gpu::Device as _};

    fn import_backbuffer<Env>(
        graph: &mut RenderGraph<'_, Env>,
        device: &FakeDevice,
    ) -> RgHandle<TextureTag> {
        let view = gfx::TextureView::new(device.id(), "backbuffer");
        graph.import_texture(
            "Backbuffer",
            None,
            view,
            RgTextureDesc::d2(128, 128, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        )
    }

    #[test]
    fn war_edge_does_not_resurrect_dead_reader_and_allows_rp_merge() {
        let device = FakeDevice::mobile_tbdr();
        let mut cache = RenderGraphCache::default();
        cache.set_capture_mode(RgCaptureMode::Live);
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let scene_color = graph.create_texture(
                "SceneColor",
                RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float),
            );
            let scene_depth = graph.create_texture(
                "SceneDepth",
                RgTextureDesc::d2(128, 128, gfx::Format::Depth32Float),
            );
            let opaque_snapshot = graph.create_texture(
                "OpaqueSnapshot",
                RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float),
            );

            {
                let mut p = graph.add_raster_pass("ForwardOpaque");
                p.use_color_target(0, scene_color, AttachmentAccess::WriteClear([0.0; 4]));
                p.use_depth_stencil(scene_depth, AttachmentAccess::WriteClear(1.0));
                p.execute(|ctx| {
                    ctx.env_mut().push("ForwardOpaque");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Skybox");
                p.use_color_target(0, scene_color, AttachmentAccess::ReadModifyWrite);
                p.use_depth_readonly(scene_depth);
                p.execute(|ctx| {
                    ctx.env_mut().push("Skybox");
                    Ok(())
                });
            }
            // Reads SceneColor + SceneDepth and writes OpaqueSnapshot, which nobody consumes.
            // Transparent's ReadModifyWrite on SceneColor emits a WAR edge from this pass.
            {
                let mut p = graph.add_raster_pass("OpaqueSnapshot");
                let _c = p.read_texture(scene_color, ResourceStateFlags::SHADER_READ_PS);
                let _d = p.read_texture(scene_depth, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, opaque_snapshot, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("OpaqueSnapshot");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Transparent");
                p.use_color_target(0, scene_color, AttachmentAccess::ReadModifyWrite);
                p.use_depth_readonly(scene_depth);
                p.execute(|ctx| {
                    ctx.env_mut().push("Transparent");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("ToneMap");
                let _c = p.read_texture(scene_color, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("ToneMap");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 4);
            // ForwardOpaque + Skybox + Transparent merge into 1 RP + ToneMap = 2 RPs!
            assert_eq!(out.render_pass_group_count(), 2);
        }

        assert_eq!(executed, vec!["ForwardOpaque", "Skybox", "Transparent", "ToneMap"]);

        let snap = RgDebugSnapshot::decode_binary(cache.last_snapshot_bytes().unwrap()).unwrap();
        let os_pass = snap.passes.iter().find(|p| p.name == "OpaqueSnapshot").unwrap();
        assert!(os_pass.is_culled);

        let os_res = snap.resources.iter().find(|r| r.name == "OpaqueSnapshot").unwrap();
        assert!(os_res.is_culled);
        let os_node = cache.textures.iter().find(|t| t.name == "OpaqueSnapshot").unwrap();
        assert!(os_node.physical_texture.is_none());

        // Because OpaqueSnapshot was culled, nothing samples SceneDepth -> Memoryless!
        let depth_res = snap.resources.iter().find(|r| r.name == "SceneDepth").unwrap();
        assert!(depth_res.memoryless_eligible);
        assert!(depth_res.is_memoryless);
    }

    #[test]
    fn waw_edge_does_not_resurrect_completely_overwritten_dead_writer() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let color = graph.create_texture(
                "Color",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
            );
            let dead_input = graph.create_texture(
                "DeadInput",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            );

            {
                let mut p = graph.add_raster_pass("DeadProducer");
                p.use_color_target(0, dead_input, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadProducer");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("DeadFirstWrite");
                let _r = p.read_texture(dead_input, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, color, AttachmentAccess::WriteClear([1.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadFirstWrite");
                    Ok(())
                });
            }
            // Completely overwrites Color without reading DeadFirstWrite's output -> WAW edge only.
            {
                let mut p = graph.add_raster_pass("FullOverwrite");
                p.use_color_target(0, color, AttachmentAccess::WriteClear([0.2; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("FullOverwrite");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Present");
                let _r = p.read_texture(color, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Present");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 2);
        }

        assert_eq!(executed, vec!["FullOverwrite", "Present"]);
        let dead_in = cache.textures.iter().find(|t| t.name == "DeadInput").unwrap();
        assert!(dead_in.is_culled);
        assert!(dead_in.physical_texture.is_none());
    }

    #[test]
    fn cascading_dead_chain_attached_only_via_war_is_entirely_culled() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let scene = graph.create_texture(
                "Scene",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
            );
            let dead_a = graph.create_texture("DeadA", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));
            let dead_b = graph.create_texture("DeadB", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));
            let dead_c = graph.create_texture("DeadC", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));

            {
                let mut p = graph.add_raster_pass("SceneBase");
                p.use_color_target(0, scene, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("SceneBase");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("DeadStep1");
                p.use_color_target(0, dead_a, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadStep1");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("DeadStep2");
                let _a = p.read_texture(dead_a, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, dead_b, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadStep2");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("DeadLeafWithWar");
                let _b = p.read_texture(dead_b, ResourceStateFlags::SHADER_READ_PS);
                let _s = p.read_texture(scene, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, dead_c, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadLeafWithWar");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("SceneOverlay");
                p.use_color_target(0, scene, AttachmentAccess::ReadModifyWrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("SceneOverlay");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Present");
                let _s = p.read_texture(scene, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Present");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 3);
        }

        assert_eq!(executed, vec!["SceneBase", "SceneOverlay", "Present"]);
        for name in ["DeadA", "DeadB", "DeadC"] {
            let tex = cache.textures.iter().find(|t| t.name == name).unwrap();
            assert!(tex.is_culled, "{name} should be culled");
            assert!(tex.physical_texture.is_none(), "{name} should allocate zero memory");
        }
    }

    #[test]
    fn live_reader_between_writer_and_modifier_remains_alive_via_raw() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let scene_color = graph.create_texture(
                "SceneColor",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
            );
            let opaque_snapshot = graph.create_texture(
                "OpaqueSnapshot",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
            );

            {
                let mut p = graph.add_raster_pass("Forward");
                p.use_color_target(0, scene_color, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("Forward");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("OpaqueSnapshot");
                let _c = p.read_texture(scene_color, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, opaque_snapshot, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("OpaqueSnapshot");
                    Ok(())
                });
            }
            // Transparent actually consumes OpaqueSnapshot via RAW!
            {
                let mut p = graph.add_raster_pass("Transparent");
                let _s = p.read_texture(opaque_snapshot, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, scene_color, AttachmentAccess::ReadModifyWrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Transparent");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Present");
                let _c = p.read_texture(scene_color, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Present");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 4);
        }

        assert_eq!(
            executed,
            vec!["Forward", "OpaqueSnapshot", "Transparent", "Present"]
        );
        let snap_tex = cache
            .textures
            .iter()
            .find(|t| t.name == "OpaqueSnapshot")
            .unwrap();
        assert!(!snap_tex.is_culled);
        assert!(snap_tex.physical_texture.is_some());
    }

    #[test]
    fn read_modify_write_chain_preserves_initial_writer_via_raw() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let scene = graph.create_texture(
                "Scene",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
            );

            {
                let mut p = graph.add_raster_pass("Base");
                p.use_color_target(0, scene, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("Base");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Overlay1");
                p.use_color_target(0, scene, AttachmentAccess::ReadModifyWrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Overlay1");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Overlay2");
                p.use_color_target(0, scene, AttachmentAccess::ReadModifyWrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Overlay2");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Present");
                let _s = p.read_texture(scene, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Present");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 4);
            assert_eq!(out.render_pass_group_count(), 2);
        }

        assert_eq!(executed, vec!["Base", "Overlay1", "Overlay2", "Present"]);
    }

    #[test]
    fn external_extracted_and_never_cull_roots_preserve_raw_producers_while_culling_war_reader() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let hist_slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let ext_tex = import_backbuffer(&mut graph, &device);
            let t_ext = graph.create_texture("ForExt", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
            let t_hist = graph.create_texture("ForHist", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
            let hist_out = graph.create_texture("HistOut", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
            let t_nc = graph.create_texture("ForNeverCull", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
            let dead_out = graph.create_texture("DeadExtOut", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));

            {
                let mut p = graph.add_raster_pass("ProdForExt");
                p.use_color_target(0, t_ext, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("ProdForExt");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("WriteExt1");
                let _r = p.read_texture(t_ext, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, ext_tex, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("WriteExt1");
                    Ok(())
                });
            }
            // Dead reader of External texture before WriteExt2 modifies it (WAR edge to root).
            {
                let mut p = graph.add_raster_pass("DeadExtReader");
                let _r = p.read_texture(ext_tex, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, dead_out, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadExtReader");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("WriteExt2");
                p.use_color_target(0, ext_tex, AttachmentAccess::ReadModifyWrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("WriteExt2");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("ProdForHist");
                p.use_color_target(0, t_hist, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("ProdForHist");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("WriteHist");
                let _r = p.read_texture(t_hist, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, hist_out, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("WriteHist");
                    Ok(())
                });
            }
            graph
                .extract_history(hist_out, hist_slot, ResourceStateFlags::SHADER_READ_PS)
                .unwrap();

            {
                let mut p = graph.add_raster_pass("ProdForNeverCull");
                p.use_color_target(0, t_nc, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("ProdForNeverCull");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_compute_pass("NeverCullSideEffect");
                p.never_cull();
                let _r = p.read_texture(t_nc, ResourceStateFlags::SHADER_READ_CS);
                p.execute(|ctx| {
                    ctx.env_mut().push("NeverCullSideEffect");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 7);
        }

        assert_eq!(
            executed,
            vec![
                "ProdForExt",
                "WriteExt1",
                "WriteExt2",
                "ProdForHist",
                "WriteHist",
                "ProdForNeverCull",
                "NeverCullSideEffect",
            ]
        );
        let dead_tex = cache.textures.iter().find(|t| t.name == "DeadExtOut").unwrap();
        assert!(dead_tex.is_culled);
        assert!(dead_tex.physical_texture.is_none());
    }

    #[test]
    fn subresource_dead_mip_pass_is_culled_while_all_mip_reader_keeps_all_writers() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();

        // Case A: Dead mip 1 downsample reads mip 0 before ModifyMip0 writes mip 0 (WAR on mip 0).
        // Present only reads mip 0 -> DeadMip1 must be culled!
        let mut executed_a = Vec::new();
        let mut encoder_a = device.encoder();
        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let pyr = graph.create_texture(
                "Pyramid",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float).with_mips(2),
            );
            {
                let mut p = graph.add_compute_pass("WriteMip0");
                let _w = p.write_texture_subresource(
                    pyr,
                    SubresourceRange::mip(0),
                    ResourceStateFlags::STORAGE_WRITE_CS,
                );
                p.execute(|ctx| {
                    ctx.env_mut().push("WriteMip0");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_compute_pass("DeadMip1");
                let _r = p.read_texture_subresource(
                    pyr,
                    SubresourceRange::mip(0),
                    ResourceStateFlags::SHADER_READ_CS,
                );
                let _w = p.write_texture_subresource(
                    pyr,
                    SubresourceRange::mip(1),
                    ResourceStateFlags::STORAGE_WRITE_CS,
                );
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadMip1");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_compute_pass("UpdateMip0");
                let _rw = p.write_texture_subresource(
                    pyr,
                    SubresourceRange::mip(0),
                    ResourceStateFlags::STORAGE_READ_WRITE_CS,
                );
                p.execute(|ctx| {
                    ctx.env_mut().push("UpdateMip0");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("PresentMip0");
                let _r = p.read_texture_subresource(
                    pyr,
                    SubresourceRange::mip(0),
                    ResourceStateFlags::SHADER_READ_PS,
                );
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("PresentMip0");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder_a, &mut executed_a)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 3);
        }
        assert_eq!(executed_a, vec!["WriteMip0", "UpdateMip0", "PresentMip0"]);

        // Case B: Present reads SubresourceRange::ALL -> both mip 0 and mip 1 writers stay alive!
        let mut executed_b = Vec::new();
        let mut encoder_b = device.encoder();
        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let pyr = graph.create_texture(
                "PyramidAll",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float).with_mips(2),
            );
            {
                let mut p = graph.add_compute_pass("WriteMip0");
                let _w = p.write_texture_subresource(
                    pyr,
                    SubresourceRange::mip(0),
                    ResourceStateFlags::STORAGE_WRITE_CS,
                );
                p.execute(|ctx| {
                    ctx.env_mut().push("WriteMip0");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_compute_pass("WriteMip1");
                let _r = p.read_texture_subresource(
                    pyr,
                    SubresourceRange::mip(0),
                    ResourceStateFlags::SHADER_READ_CS,
                );
                let _w = p.write_texture_subresource(
                    pyr,
                    SubresourceRange::mip(1),
                    ResourceStateFlags::STORAGE_WRITE_CS,
                );
                p.execute(|ctx| {
                    ctx.env_mut().push("WriteMip1");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("PresentAll");
                let _r = p.read_texture(pyr, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("PresentAll");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder_b, &mut executed_b)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 3);
        }
        assert_eq!(executed_b, vec!["WriteMip0", "WriteMip1", "PresentAll"]);
    }

    #[test]
    fn buffer_war_and_waw_do_not_resurrect_dead_compute_passes() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let shared_buf = graph.create_buffer("SharedBuf", RgBufferDesc::new(1024));
            let dead_buf = graph.create_buffer("DeadBuf", RgBufferDesc::new(2048));

            // Dead WAW writer overwritten by LiveInit
            {
                let mut p = graph.add_compute_pass("DeadBufInit");
                let _w = p.write_buffer(shared_buf, ResourceStateFlags::STORAGE_WRITE_CS);
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadBufInit");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_compute_pass("LiveBufInit");
                let _w = p.write_buffer(shared_buf, ResourceStateFlags::STORAGE_WRITE_CS);
                p.execute(|ctx| {
                    ctx.env_mut().push("LiveBufInit");
                    Ok(())
                });
            }
            // Dead WAR reader of shared_buf before UpdateBuf modifies it
            {
                let mut p = graph.add_compute_pass("DeadBufInspect");
                let _r = p.read_buffer(shared_buf, ResourceStateFlags::SHADER_READ_CS);
                let _w = p.write_buffer(dead_buf, ResourceStateFlags::STORAGE_WRITE_CS);
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadBufInspect");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_compute_pass("UpdateBuf");
                let _rw = p.write_buffer(shared_buf, ResourceStateFlags::STORAGE_READ_WRITE_CS);
                p.execute(|ctx| {
                    ctx.env_mut().push("UpdateBuf");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("ConsumeBuf");
                let _r = p.read_buffer(shared_buf, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("ConsumeBuf");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 3);
        }

        assert_eq!(executed, vec!["LiveBufInit", "UpdateBuf", "ConsumeBuf"]);
        let dead = cache.buffers.iter().find(|b| b.name == "DeadBuf").unwrap();
        assert!(dead.is_culled);
        assert!(dead.physical.is_none());
    }

    #[test]
    fn copy_pass_war_and_fetch_lowered_dead_branch_are_culled() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut executed = Vec::new();
        let mut encoder = device.encoder();

        {
            let mut graph = cache.begin_frame::<Vec<&'static str>>();
            let backbuffer = import_backbuffer(&mut graph, &device);
            let scene = graph.create_texture(
                "Scene",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
            );
            let dead_copy_dst = graph.create_texture(
                "DeadCopyDst",
                RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
            );

            {
                let mut p = graph.add_raster_pass("SceneBase");
                p.use_color_target(0, scene, AttachmentAccess::WriteClear([0.0; 4]));
                p.execute(|ctx| {
                    ctx.env_mut().push("SceneBase");
                    Ok(())
                });
            }
            // Dead Copy pass reading Scene before SceneOverlay modifies Scene (WAR),
            // followed by a dead SingleLayer Framebuffer Fetch pass that lowers to Ping-Pong.
            {
                let mut p = graph.add_copy_pass("DeadCopySnapshot");
                let _r = p.read_texture(scene, ResourceStateFlags::COPY_SRC);
                let _w = p.write_texture(dead_copy_dst, ResourceStateFlags::COPY_DST);
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadCopySnapshot");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("DeadFetchOnCopy");
                let _pair = p.use_color_target_fetch(0, dead_copy_dst, FetchKind::SingleLayer);
                p.execute(|ctx| {
                    ctx.env_mut().push("DeadFetchOnCopy");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("SceneOverlay");
                p.use_color_target(0, scene, AttachmentAccess::ReadModifyWrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("SceneOverlay");
                    Ok(())
                });
            }
            {
                let mut p = graph.add_raster_pass("Present");
                let _r = p.read_texture(scene, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
                p.execute(|ctx| {
                    ctx.env_mut().push("Present");
                    Ok(())
                });
            }

            let out = graph
                .compile_and_execute(&device, &mut encoder, &mut executed)
                .unwrap();
            assert_eq!(out.executed_pass_count(), 3);
            // SceneBase + SceneOverlay merge into 1 RP + Present = 2 RPs
            assert_eq!(out.render_pass_group_count(), 2);
        }

        assert_eq!(executed, vec!["SceneBase", "SceneOverlay", "Present"]);
        for name in ["DeadCopyDst", "DeadCopyDst_fetch_pp"] {
            let tex = cache.textures.iter().find(|t| t.name == name).unwrap();
            assert!(tex.is_culled, "{name} should be culled");
            assert!(tex.physical_texture.is_none(), "{name} should allocate zero memory");
        }
    }
}
