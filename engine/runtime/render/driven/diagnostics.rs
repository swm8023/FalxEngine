//! Diagnostics are opt-in. The renderer never maps a buffer to decide what to submit.
use super::SubmissionMode;
use crate::foundation::{Result, ensure};
use crate::render::scene_draw::{CullViewKind, PassTag, RenderQueueRange};
use crate::rhi::{gfx, gpu};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawCounts {
    pub encoded: u64,
    pub nonempty: u64,
    pub triangles: u64,
}

impl DrawCounts {
    pub(crate) fn record(&mut self, index_count: u32, instances: u32) {
        self.encoded += 1;
        if index_count != 0 && instances != 0 {
            self.nonempty += 1;
            self.triangles += u64::from(index_count / 3) * u64::from(instances);
        }
    }
}

#[derive(Debug, Clone)]
pub struct PassReport {
    pub view_key: u64,
    pub view: CullViewKind,
    pub pass: PassTag,
    pub queue: RenderQueueRange,
    pub direct: DrawCounts,
    pub indirect: DrawCounts,
    pub arguments: Vec<[u32; 5]>,
    /// Optional diagnostics for small pages. One packed index stream and
    /// reference table per physical page, in GPU submission order.
    pub compact: Vec<(Vec<u32>, Vec<[u32; 4]>)>,
    pub cluster_batches: u32,
    pub cluster_pages: u32,
    pub instance_pages: u32,
    pub node_visits: u64,
    pub subtrees_rejected: u64,
    pub skipped_nodes: u64,
    pub tested_leaves: u64,
    pub direct_items: usize,
    pub supplementary: bool,
}

#[derive(Default, Debug, Clone)]
pub struct FrameReport {
    pub animation_seconds: f64,
    pub requested: SubmissionMode,
    pub actual: SubmissionMode,
    pub fallback: Option<super::FallbackReason>,
    pub compatibility_lods: usize,
    pub instance_only_items: u64,
    pub passes: Vec<PassReport>,
    pub uploaded_bytes: u64,
    /// Subset of uploaded_bytes for LOD selection, including camera headers.
    pub lod_uploaded_bytes: u64,
    pub capacity_fallbacks: u64,
    pub cluster_output_bytes: u64,
    pub template_hits: u32,
    pub order_hits: u32,
    pub replayed: bool,
    pub patched_poses: usize,
    /// Contiguous object-buffer uploads while patching a retired slot.
    pub pose_upload_calls: usize,
    pub pose_upload_bytes: u64,
    /// Number of dirty candidate records and resulting writes on a retained slot.
    pub cull_record_edits: usize,
    pub cull_record_uploads: usize,
    pub ranges: Vec<super::ranges::RangeStats>,
    pub selections: Vec<(super::selection::Identity, Option<u8>)>,
}

impl FrameReport {
    /// Main shading only. Count Forward extras alongside GBuffer, not shadow/depth/velocity.
    pub fn main_shading(&self, view_key: u64) -> DrawCounts {
        let mut out = DrawCounts::default();
        for p in &self.passes {
            if p.view == CullViewKind::Primary
                && p.view_key == view_key
                && matches!(
                    p.queue,
                    RenderQueueRange::Opaque
                        | RenderQueueRange::AlphaTest
                        | RenderQueueRange::OpaqueAndAlphaTest
                )
                && matches!(p.pass, PassTag::Forward | PassTag::Deferred)
            {
                for n in [p.direct, p.indirect] {
                    out.encoded += n.encoded;
                    out.nonempty += n.nonempty;
                    out.triangles += n.triangles;
                }
            }
        }
        out
    }
}

#[derive(Default, Clone)]
pub(crate) struct Capture {
    pub report: FrameReport,
    pub clusters: Vec<(usize, gfx::Buffer, u64, u32)>,
    pub buffers: Vec<(usize, gfx::Buffer, u64)>,
    pub compact: Vec<(usize, gfx::Buffer, u64, gfx::Buffer, u64)>,
}

impl Capture {
    pub async fn read(&self, device: &dyn gpu::Device) -> Result<FrameReport> {
        let mut report = self.report.clone();
        if self.buffers.is_empty() {
            return Ok(report);
        }
        let mut encoder = device.encoder();
        let mut staging = Vec::new();
        for (pass, source, bytes) in &self.buffers {
            let buffer = device.buffer(
                *bytes,
                gpu::BufferUsage::COPY_DST | gpu::BufferUsage::MAP_READ,
            )?;
            encoder.copy_buffer(source, 0, &buffer, 0, *bytes);
            staging.push((*pass, buffer, *bytes));
        }
        let mut counters = Vec::new();
        for (pass, src, n, batches) in &self.clusters {
            let dst = device.buffer(*n, gpu::BufferUsage::COPY_DST | gpu::BufferUsage::MAP_READ)?;
            encoder.copy_buffer(src, 0, &dst, 0, *n);
            counters.push((*pass, dst, *n, *batches));
        }
        let mut pages = Vec::new();
        for (pass, ib, indices, refs, entries) in &self.compact {
            let n = *indices + *entries;
            let cpu = device.buffer(n, gpu::BufferUsage::COPY_DST | gpu::BufferUsage::MAP_READ)?;
            encoder.copy_buffer(ib, 0, &cpu, 0, *indices);
            encoder.copy_buffer(refs, 0, &cpu, *indices, *entries);
            pages.push((*pass, cpu, *indices, n));
        }
        let ticket = device.queue().submit(vec![encoder.finish()])?;
        for (pass, buffer, indices, n) in pages {
            let row = device.read_buffer(&buffer, 0..n, ticket).await?;
            ensure(row.len() as u64 == n, "truncated compact page")?;
            let (ib, refs) = row.split_at(indices as usize);
            report.passes[pass].compact.push((
                ib.chunks_exact(4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .collect(),
                refs.chunks_exact(16)
                    .map(|v| {
                        std::array::from_fn(|i| {
                            u32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap())
                        })
                    })
                    .collect(),
            ));
        }
        for (i, b, n, batches) in counters {
            let raw = device.read_buffer(&b, 0..n, ticket).await?;
            ensure(raw.len() as u64 == n, "truncated cluster counters")?;
            let pass = &mut report.passes[i];
            pass.cluster_batches += batches;
            pass.cluster_pages += 1;
            for row in raw.chunks_exact(32) {
                let get = |i: usize| {
                    u64::from(u32::from_le_bytes(
                        row[4 * i..4 * i + 4].try_into().unwrap(),
                    ))
                };
                pass.node_visits += get(2);
                pass.subtrees_rejected += get(3);
                pass.skipped_nodes += get(4);
                pass.tested_leaves += get(5);
                report.capacity_fallbacks += get(6);
            }
        }
        for (i, buffer, bytes) in staging {
            let raw = device.read_buffer(&buffer, 0..bytes, ticket).await?;
            ensure(
                raw.len() as u64 == bytes && bytes.is_multiple_of(20),
                "truncated draw arguments",
            )?;
            let pass = &mut report.passes[i];
            for words in raw.chunks_exact(20) {
                let cmd: [u32; 5] = std::array::from_fn(|j| {
                    u32::from_le_bytes(words[j * 4..j * 4 + 4].try_into().unwrap())
                });
                ensure(cmd[4] == 0, "unexpected nonzero firstInstance")?;
                pass.indirect.record(cmd[0], cmd[1]);
                pass.arguments.push(cmd);
            }
        }
        Ok(report)
    }
}
