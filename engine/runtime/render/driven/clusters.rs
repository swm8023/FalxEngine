//! One Count/Scan/Scatter per compatible geometry page. Graphics batches
//! retain their own states, ordered item ranges and exclusive index intervals.
use crate::render::graph::{BufferTag, GpuUniform, RgHandle, RgPassParams, SystemShaderContract};
use crate::rhi::{gfx, gpu};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClusterOptions {
    pub enabled: bool,
    /// Skip a temporary IB when a one-leaf section already forms a single
    /// complete indexed instance batch. Distinct geometries can still merge.
    pub prefer_instancing: bool,
    pub bypass_bvh: bool,
    pub index_limit: Option<u32>,
    /// Physical 16-byte instance-section entries in the vertex reference table.
    pub reference_limit: Option<u32>,
}

#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
struct ClusterPhase {
    pub config: [u32; 4],
}

#[derive(RgPassParams)]
struct Params {
    #[rg(storage_read, name = "geometry")]
    geometry: RgHandle<BufferTag>,
    #[rg(storage_read, name = "records")]
    records: RgHandle<BufferTag>,
    #[rg(storage_read, name = "actual")]
    actual: RgHandle<BufferTag>,
    #[rg(storage_write, name = "scratch")]
    scratch: RgHandle<BufferTag>,
    #[rg(storage_write, name = "indices")]
    indices: RgHandle<BufferTag>,
    #[rg(storage_write, name = "refs")]
    refs: RgHandle<BufferTag>,
    #[rg(storage_write, name = "commands")]
    commands: RgHandle<BufferTag>,
    #[rg(storage_write, name = "visible")]
    visible: RgHandle<BufferTag>,
    #[rg(uniform_pod=ClusterPhase,name="cluster_phase_v3")]
    phase: gfx::Buffer,
}

pub(crate) const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "cluster_cull",
        collect_bindings: Params::collect_schema,
        keywords: &[],
    }
}
use super::{
    arena::Slice,
    diagnostics::Capture,
    submit::{Candidate, IndirectList},
};
use crate::{
    foundation::{Result, ensure, math::Mat4},
    render::{
        draw_resources::DrawResources,
        scene_draw::{CullFrustum, DrawBindingMode, DrawGeometry, DrawItem},
        shader::ComputePipelineEntry,
    },
};
use std::sync::Arc;

// Packed IB ABI shared by cluster_cull and the native vertex entry.
// Reserve 12 bits for instance-section and 20 for local vertex.
pub(crate) const ITEMS_PER_PAGE: usize = 1 << 12;
pub(crate) const VERTICES_PER_MESH: u32 = 1 << 20;

pub(crate) fn remaining_output(capture: &Capture) -> u64 {
    // Upper bound for transient IB + references across all passes of one
    // in-flight frame. Commands beyond this use the native instance path.
    let mb = if cfg!(target_os = "android") {
        16u64
    } else {
        64u64
    };
    (mb << 20).saturating_sub(capture.report.cluster_output_bytes)
}

#[derive(Clone)]
pub(crate) struct Input {
    pub slice: Arc<Slice>,
    pub model: Mat4,
    pub section: u32,
    pub base: i32,
}

#[derive(Clone)]
pub(crate) struct Draw {
    pub pipeline: gfx::GraphicsPipeline,
    pub bindings: gfx::Bindings,
    pub indices: gfx::Buffer,
    pub bytes: u64,
    pub command: u32,
    /// First command of the exact full-geometry backup, if reachable.
    pub fallback: Option<u32>,
}

pub(crate) struct Batch {
    pub draws: std::ops::Range<usize>,
    pub pipeline: gfx::GraphicsPipeline,
    pub layout: gpu::BindGroupLayout,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encode(
    device: &dyn gpu::Device,
    encoder: &mut gpu::CommandEncoder,
    resources: &mut DrawResources,
    pipeline: &ComputePipelineEntry,
    graphics: &[Batch],
    planes: &CullFrustum,
    candidates: &[Candidate],
    inputs: &[Input],
    batches: &[DrawItem],
    start: usize,
    capture: &mut Capture,
    pass_index: usize,
    selection: Option<&gfx::Buffer>,
    options: ClusterOptions,
    probe: Option<&super::hiz::Probe>,
) -> Result<Vec<IndirectList>> {
    use gpu::BufferUsage as U;
    let page = &inputs[0].slice.page.buffer;
    let mut rows: Vec<[u32; 4]> = planes
        .planes
        .iter()
        .map(|p| p.to_array().map(f32::to_bits))
        .collect();
    ensure(
        !graphics.is_empty() && graphics.len() <= inputs.len(),
        "invalid graphics page",
    )?;
    let mut args = vec![0u8; 20 * graphics.len()];
    let layout = super::resident::CandidateLayout::Cluster {
        probe: probe.is_some(),
    };
    let stride = layout.rows();
    let mut upper = 0u64;
    let mut spans = 0usize;
    let mut max_leaves = 1usize;
    for (group, batch) in batches.iter().enumerate() {
        let DrawGeometry::IndexedMesh {
            index_count,
            first_index,
            base_vertex,
            ..
        } = batch.geometry;
        args.extend(
            [index_count, 0, first_index, base_vertex as u32, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let DrawBindingMode::Storage {
            first_instance,
            instance_count,
        } = batch.binding_mode;
        upper += u64::from(index_count) * u64::from(instance_count);
        for i in first_instance..first_instance + instance_count {
            let geom = &inputs[i as usize];
            let c = &candidates[i as usize];
            let s = &geom.slice;
            ensure(s.page.buffer.same_resource(page), "mixed geometry pages")?;
            let section = &s.sections[geom.section as usize];
            let [x, y, z] = c.center;
            rows.push([x.to_bits(), y.to_bits(), z.to_bits(), s.vertex / 4]);
            let [x, y, z] = c.extent;
            rows.push([x, y, z, 0.].map(f32::to_bits));
            let (id, tier) = c.selection.unwrap_or((u32::MAX, 0));
            rows.push([
                c.ids.object_index,
                c.ids.material_index,
                id,
                u32::from(tier),
            ]);
            let first = geom.base as u32;
            rows.push([first, s.index / 4, s.nodes, s.order]);
            rows.push([
                section.start,
                section.end,
                (graphics.len() + group) as u32 | (u32::from(c.velocity) << 31),
                first_instance,
            ]);
            // Affine transforms only need xyz. Pack the leaf scratch range
            // and original section into the unused fourth components.
            let mut transform = geom
                .model
                .to_cols_array_2d()
                .map(|col| col.map(f32::to_bits));
            transform[0][3] = spans as u32;
            transform[1][3] = index_count;
            transform[2][3] = first_index;
            let leaves = section.len().div_ceil(2);
            spans += leaves;
            max_leaves = max_leaves.max(leaves);
            rows.extend(transform);
            if probe.is_some() {
                rows.extend([[0; 4]; 4]);
            }
        }
    }
    let n = inputs.len() as u32;
    let limits = device.indirect_limits().unwrap();
    let limit = limits
        .storage_binding_bytes
        .min(device.capabilities().max_buffer_size);
    let ref_count = n.min(options.reference_limit.unwrap_or(n));
    let ref_bytes = u64::from(ref_count.max(1)) * 16;
    let available = remaining_output(capture).saturating_sub(ref_bytes);
    let cap = upper
        .min(limit.min(available) / 4)
        .min(u64::from(options.index_limit.unwrap_or(u32::MAX))) as u32;
    let backup = u64::from(cap) < upper || ref_count < n;
    if !backup {
        // This includes every possible leaf and reference, before either
        // occlusion phase. Even a fully visible page cannot overflow.
        args.truncate(20 * graphics.len());
    }
    let mut offset = 0u64;
    let mut next_draw = 0;
    let mut item = 0usize;
    for (id, group) in graphics.iter().enumerate() {
        ensure(
            group.draws.start == next_draw && !group.draws.is_empty(),
            "noncontiguous cluster state",
        )?;
        let start = offset.min(u64::from(cap)) as u32;
        args[id * 20 + 8..id * 20 + 12].copy_from_slice(&start.to_le_bytes());
        for batch in &batches[group.draws.clone()] {
            let DrawGeometry::IndexedMesh { index_count, .. } = batch.geometry;
            let DrawBindingMode::Storage {
                first_instance,
                instance_count,
            } = batch.binding_mode;
            ensure(
                first_instance as usize == item,
                "noncontiguous cluster inputs",
            )?;
            item += instance_count as usize;
            offset += u64::from(index_count) * u64::from(instance_count);
        }
        // The last affine row's w is ignored by both frustum and Hi-Z tests.
        rows[6 + id * stride as usize + 8][3] = item as u32;
        next_draw = group.draws.end;
    }
    ensure(
        item == inputs.len() && next_draw == batches.len() && offset == upper,
        "incomplete cluster page",
    )?;
    let bytes: Vec<_> = rows
        .into_iter()
        .flatten()
        .flat_map(u32::to_le_bytes)
        .collect();
    let pages = &mut resources.cull_pages;
    let uploaded = &mut capture.report.uploaded_bytes;
    let records = pages.get(
        device,
        if probe.is_some() {
            "HiZ.ClusterCandidates"
        } else {
            "Cluster.Records"
        },
        bytes.len(),
        U::STORAGE | U::COPY_DST,
        Some(&bytes),
        uploaded,
    )?;
    pages.track_poses(candidates, layout);
    let template = pages.get(
        device,
        "Cluster.Template",
        args.len(),
        U::COPY_SRC | U::COPY_DST,
        Some(&args),
        uploaded,
    )?;
    let commands = pages.get(
        device,
        "Cluster.Args",
        args.len(),
        U::INDIRECT | U::STORAGE | U::COPY_SRC | U::COPY_DST,
        None,
        uploaded,
    )?;
    pages.reset(encoder, &template, &commands, args.len() as u64);
    let scratch = pages.get(
        device,
        "Cluster.Scratch",
        inputs.len() * 32 + spans * 16,
        U::STORAGE | U::COPY_SRC,
        None,
        uploaded,
    )?;
    let size = cap.max(1) as usize;
    capture.report.cluster_output_bytes += (size * 4) as u64 + ref_bytes;
    let indices = pages.get(
        device,
        "Cluster.Indices",
        size * 4,
        U::STORAGE | U::INDEX | U::COPY_SRC,
        None,
        uploaded,
    )?;
    let refs = pages.get(
        device,
        "Cluster.Refs",
        ref_bytes as usize,
        U::STORAGE | U::COPY_SRC,
        None,
        uploaded,
    )?;
    let visible = pages.get(
        device,
        "Cluster.Visible",
        inputs.len() * 8,
        U::STORAGE | U::VERTEX,
        None,
        uploaded,
    )?;
    if let Some(q) = probe {
        q.encode(device, encoder, resources, &records, n, Some(page))?;
    }
    let groups = (max_leaves as u32)
        .min(32)
        .min(limits.workgroups_per_dimension);
    for (i, (label, x)) in [
        ("ClusterCount", n.div_ceil(64)),
        ("ClusterScan", graphics.len() as u32),
        ("ClusterScatter", n),
    ]
    .into_iter()
    .enumerate()
    {
        let phase = ClusterPhase {
            config: [
                i as u32,
                n | (ref_count << 16),
                cap,
                (groups << 8) | (stride << 1) | u32::from(!options.bypass_bvh),
            ],
        };
        let bytes = phase.as_bytes();
        let uniform = resources.cull_pages.get(
            device,
            "Cluster.Phase",
            bytes.len(),
            U::UNIFORM | U::COPY_DST,
            Some(bytes),
            uploaded,
        )?;
        let buffers = [
            page,
            &records,
            selection.unwrap_or(&records),
            &scratch,
            &indices,
            &refs,
            &commands,
            &visible,
            &uniform,
        ];
        let entries: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| gpu::BindingEntry {
                binding: i as u32,
                resource: gpu::Binding::Buffer(b),
            })
            .collect();
        let group = device.bind_group(&pipeline.layouts[0], &entries)?;
        resources.cull_pages.dispatch(
            encoder,
            label,
            &pipeline.raw,
            group,
            [x, if i == 2 { groups } else { 1 }, 1],
        );
    }
    capture
        .buffers
        .push((pass_index, commands.clone(), args.len() as u64));
    capture.clusters.push((
        pass_index,
        scratch,
        u64::from(n) * 32,
        graphics.len() as u32,
    ));
    // Post-submit inspection only. Keep this bounded even during a large
    // performance sweep; no readback is enqueued by the renderer itself.
    if size <= 256 && ref_count <= 8 && capture.compact.len() < 16 {
        capture.compact.push((
            pass_index,
            indices.clone(),
            (size * 4) as u64,
            refs.clone(),
            ref_bytes,
        ));
    }
    let mut out = Vec::with_capacity(graphics.len());
    for (id, state) in graphics.iter().enumerate() {
        let bindings = device.bind_group(
            &state.layout,
            &[
                gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Buffer(page),
                },
                gpu::BindingEntry {
                    binding: 1,
                    resource: gpu::Binding::Buffer(&refs),
                },
            ],
        )?;
        out.push(IndirectList {
            first_command: 0,
            batches: start + state.draws.start..start + state.draws.end,
            draws: batches[state.draws.clone()].to_vec(),
            commands: commands.clone(),
            visible: visible.clone(),
            cluster: Some(Draw {
                pipeline: state.pipeline.clone(),
                bindings,
                indices: indices.clone(),
                bytes: (size * 4) as u64,
                command: id as u32,
                fallback: backup.then_some((graphics.len() + state.draws.start) as u32),
            }),
        });
    }
    Ok(out)
}
