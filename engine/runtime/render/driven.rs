//! Mesh submission shared by the CPU and native GPU paths.
pub(crate) mod arena;
pub mod clusters;
pub mod diagnostics;
pub(crate) mod hiz;
pub mod lod;
pub mod ranges;
pub(crate) mod resident;
pub mod selection;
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

/// Why the requested native path did not run. Capacity failures after
/// selection are reported separately: they keep GPU ownership of the LOD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    WebCompatibility,
    NoIndirectCompute,
    ComputeLimits,
    MissingShader,
    VertexPullingLimits,
}

impl SubmissionMode {
    pub(crate) fn resolve(
        self,
        device: &dyn crate::rhi::gpu::Device,
        index: &crate::render::shader::ShaderIndex,
        clusters: bool,
    ) -> (Self, Option<FallbackReason>) {
        use FallbackReason::*;
        if self != Self::Gpu {
            return (self, None);
        }
        if cfg!(target_arch = "wasm32") {
            return (Self::Cpu, Some(WebCompatibility));
        }
        let Some(l) = device.indirect_limits() else {
            return (Self::Cpu, Some(NoIndirectCompute));
        };
        let bytes = l
            .storage_binding_bytes
            .min(device.capabilities().max_buffer_size);
        if l.workgroup_size_x < 64
            || l.workgroups_per_dimension == 0
            || l.storage_buffers_per_stage < 4
            || bytes < 160
        {
            return (Self::Cpu, Some(ComputeLimits));
        }
        if index.compute_key("instance_cull", &[]).is_err()
            || index.compute_key("select_lod", &[]).is_err()
        {
            return (Self::Cpu, Some(MissingShader));
        }
        if clusters {
            if !l.vertex_storage
                || l.storage_buffers_per_stage < 8
                || device.capabilities().max_bind_groups < 4
                || bytes < 32 + 256 * 16
            {
                return (Self::Gpu, Some(VertexPullingLimits));
            }
            if index.compute_key("cluster_cull", &[]).is_err() {
                return (Self::Gpu, Some(MissingShader));
            }
        }
        (Self::Gpu, None)
    }
}
