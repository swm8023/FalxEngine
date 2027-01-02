//! Diagnostics are opt-in. The renderer never maps a buffer to decide what to submit.
use super::SubmissionMode;
use crate::foundation::{Result, ensure};
use crate::render::scene_draw::{CullViewKind, PassTag};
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
    pub direct: DrawCounts,
    pub indirect: DrawCounts,
    pub arguments: Vec<[u32; 5]>,
}

#[derive(Default, Debug, Clone)]
pub struct FrameReport {
    pub requested: SubmissionMode,
    pub actual: SubmissionMode,
    pub passes: Vec<PassReport>,
    pub uploaded_bytes: u64,
    pub capacity_fallbacks: u64,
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

#[derive(Default)]
pub(crate) struct Capture {
    pub report: FrameReport,
    pub buffers: Vec<(usize, gfx::Buffer, u64)>,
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
        let ticket = device.queue().submit(vec![encoder.finish()])?;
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
