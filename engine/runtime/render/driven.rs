//! Mesh submission shared by the CPU and native GPU paths.
pub(crate) mod arena;
pub mod clusters;
pub mod diagnostics;
pub(crate) mod hiz;
pub mod lod;
pub mod ranges;
pub mod selection;
pub(crate) mod resident;
pub(crate) mod submit;

pub use diagnostics::{DrawCounts, FrameReport, PassReport};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, crate::ecs::Resource)]
pub enum SubmissionMode {
    /// Existing view culling, platform order and adjacent coalescing.
    #[default]
    Legacy,
    /// Parallel CPU view culling, state regrouping and direct instancing.
    Cpu,
    /// Native compute culling and a single indexed indirect call per batch.
    Gpu,
}

impl SubmissionMode {
    pub(crate) fn resolve(
        self,
        device: &dyn crate::rhi::gpu::Device,
        index: &crate::render::shader::ShaderIndex,
    ) -> Self {
        if self == Self::Gpu
            && (cfg!(target_arch = "wasm32")
                || !device
                    .indirect_limits()
                    .is_some_and(|l| l.workgroup_size_x >= 64 && l.storage_buffers_per_stage >= 4)
                || index.compute_key("instance_cull", &[]).is_err()
                || index.compute_key("select_lod", &[]).is_err())
        {
            Self::Cpu
        } else {
            self
        }
    }
}
