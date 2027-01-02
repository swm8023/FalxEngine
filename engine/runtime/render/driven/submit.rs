//! Compute produces one disjoint instance span and one indexed command per
//! compatible group. CPU templates reserve space, never decide the GPU counts.
use super::diagnostics::Capture;
use crate::foundation::{Result, ensure};
use crate::render::{
    graph::{BufferTag, RgHandle, RgPassParams, SystemShaderContract},
    scene_draw::{CullFrustum, DrawBindingMode, DrawGeometry, DrawInstance, DrawItem},
    shader::ComputePipelineEntry,
};
use crate::rhi::{gfx, gpu};

#[derive(RgPassParams)]
struct InstanceCullParams {
    #[rg(storage_read, name = "candidates_v2")]
    candidates: RgHandle<BufferTag>,
    #[rg(storage_write, name = "visible")]
    visible: RgHandle<BufferTag>,
    #[rg(storage_write, name = "commands")]
    commands: RgHandle<BufferTag>,
    #[rg(storage_read, name = "selected")]
    selected: RgHandle<BufferTag>,
}

pub(crate) const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "instance_cull",
        collect_bindings: InstanceCullParams::collect_schema,
        keywords: &[],
    }
}

#[derive(Clone)]
pub struct IndirectList {
    pub draws: Vec<DrawItem>,
    pub(crate) cluster: Option<super::clusters::Draw>,
    pub batches: std::ops::Range<usize>,
    pub(crate) first_command: u32,
    pub visible: gfx::Buffer,
    pub commands: gfx::Buffer,
}

#[derive(Clone, Copy)]
pub(crate) struct Candidate {
    pub ids: DrawInstance,
    pub velocity: bool,
    pub source_index: usize,
    pub selection: Option<(u32, u8)>,
    pub center: [f32; 3],
    pub extent: [f32; 3],
}

fn words<const N: usize>(dst: &mut Vec<u8>, values: [u32; N]) {
    dst.extend(values.into_iter().flat_map(u32::to_le_bytes));
}

pub(crate) fn capacity(device: &dyn gpu::Device) -> usize {
    let Some(l) = device.indirect_limits() else {
        return 0;
    };
    let bytes = l
        .storage_binding_bytes
        .min(device.capabilities().max_buffer_size);
    (bytes.saturating_sub(96) / 64)
        .min(u64::from(l.workgroups_per_dimension))
        .min(u64::from(u32::MAX)) as usize
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encode(
    device: &dyn gpu::Device,
    encoder: &mut gpu::CommandEncoder,
    pipeline: &ComputePipelineEntry,
    frustum: &CullFrustum,
    candidates: &[Candidate],
    batches: &[DrawItem],
    start: usize,
    capture: &mut Capture,
    pass_index: usize,
    selection: Option<&gfx::Buffer>,
    resources: &mut crate::render::draw_resources::DrawResources,
    probe: Option<&super::hiz::Probe>,
) -> Result<IndirectList> {
    use gpu::BufferUsage as U;
    let mut inputs = Vec::with_capacity(96 + 64 * candidates.len());
    for n in frustum.planes {
        words(&mut inputs, n.to_array().map(f32::to_bits));
    }
    let mut args = Vec::with_capacity(batches.len() * 20);
    let mut cursor = 0;
    for (group, item) in batches.iter().enumerate() {
        let DrawGeometry::IndexedMesh {
            first_index,
            index_count,
            base_vertex,
            ..
        } = &item.geometry;
        let DrawBindingMode::Storage {
            first_instance,
            instance_count,
        } = item.binding_mode;
        ensure(
            cursor == first_instance,
            "non-contiguous candidate allocation",
        )?;
        cursor += instance_count;
        words(
            &mut args,
            [*index_count, 0, *first_index, *base_vertex as u32, 0],
        );
        for c in &candidates[first_instance as usize..cursor as usize] {
            let [x, y, z] = c.center;
            words(&mut inputs, [x, y, z, 1.].map(f32::to_bits));
            let [x, y, z] = c.extent;
            words(&mut inputs, [x, y, z, 0.].map(f32::to_bits));
            words(
                &mut inputs,
                [c.ids.object_index, c.ids.material_index, 0, 0],
            );
            let (slot, tier) = c.selection.unwrap_or((u32::MAX, 0));
            words(
                &mut inputs,
                [slot, u32::from(tier), u32::from(c.velocity) << 31, 0],
            );
        }
        let offset = 96 + 64 * group + 40;
        inputs[offset..offset + 4].copy_from_slice(&first_instance.to_le_bytes());
        inputs[offset + 4..offset + 8].copy_from_slice(&instance_count.to_le_bytes());
    }
    ensure(
        cursor as usize == candidates.len(),
        "missing indirect candidates",
    )?;
    let pages = &mut resources.cull_pages;
    let uploaded = &mut capture.report.uploaded_bytes;
    let scene = pages.get(
        device,
        if probe.is_some() {
            "HiZ.InstanceCandidates"
        } else {
            "InstanceCull.Candidates"
        },
        inputs.len(),
        U::STORAGE | U::COPY_DST,
        Some(&inputs),
        uploaded,
    )?;
    pages.track_poses(candidates, super::resident::CandidateLayout::Instance);
    let visible = pages.get(
        device,
        "InstanceCull.Visible",
        cursor as usize * 8,
        U::STORAGE | U::VERTEX,
        None,
        uploaded,
    )?;
    let template = pages.get(
        device,
        "InstanceCull.Template",
        args.len(),
        U::COPY_SRC | U::COPY_DST,
        Some(&args),
        uploaded,
    )?;
    let commands = pages.get(
        device,
        "InstanceCull.IndexedArgs",
        args.len(),
        U::INDIRECT | U::STORAGE | U::COPY_DST | U::COPY_SRC,
        None,
        uploaded,
    )?;
    pages.reset(encoder, &template, &commands, args.len() as u64);
    if let Some(q) = probe {
        q.encode(device, encoder, resources, &scene, cursor, None)?;
    }
    let group = device.bind_group(
        &pipeline.layouts[0],
        &[
            gpu::BindingEntry {
                binding: 0,
                resource: gpu::Binding::Buffer(&scene),
            },
            gpu::BindingEntry {
                binding: 1,
                resource: gpu::Binding::Buffer(&visible),
            },
            gpu::BindingEntry {
                binding: 2,
                resource: gpu::Binding::Buffer(&commands),
            },
            gpu::BindingEntry {
                binding: 3,
                resource: gpu::Binding::Buffer(selection.unwrap_or(&scene)),
            },
        ],
    )?;
    resources.cull_pages.dispatch(
        encoder,
        "InstanceCull",
        &pipeline.raw,
        group,
        [batches.len() as u32, 1, 1],
    );
    capture
        .buffers
        .push((pass_index, commands.clone(), args.len() as u64));
    Ok(IndirectList {
        first_command: 0,
        draws: batches.to_vec(),
        cluster: None,
        batches: start..start + batches.len(),
        visible,
        commands,
    })
}
