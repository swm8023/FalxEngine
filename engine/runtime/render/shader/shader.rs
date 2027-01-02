//! Runtime shader library wrapper (`PbrShaders`), stage program handles, O(1) variant routing
//! (`ShaderIndex`), and Blake3-keyed RHI `gpu::ShaderModule` + graphics `PipelineCache`.

pub mod index;
pub mod pipeline_cache;

pub use index::{ShaderIndex, SystemPipelineState};
pub use pipeline_cache::{
    ComputePipelineEntry, ComputePipelineKey, ObjectGroupKind, Pipeline, PipelineCache,
    PipelineKey, StencilMode,
};

use crate::fileloader::{
    shader::Stage,
    shader_v2::{CompiledStageRef, CompiledVariant, ShaderLibraryV2, StageBlobPayload},
};
use crate::foundation::{Error, Result};
use crate::rhi::gpu;

#[derive(Clone, Copy)]
pub struct PbrShaders<'a> {
    pub(crate) library: &'a ShaderLibraryV2,
    native_artifacts: bool,
}

impl<'a> PbrShaders<'a> {
    pub fn web(library: &'a ShaderLibraryV2) -> Self {
        Self {
            library,
            native_artifacts: false,
        }
    }

    /// # Safety
    /// The library must contain only native artifacts emitted by Falx's build for the running
    /// executable. The bytecode must match its reflected bindings, stages and entry points.
    pub unsafe fn embedded_native(library: &'a ShaderLibraryV2) -> Self {
        Self {
            library,
            native_artifacts: true,
        }
    }

    pub(crate) fn stage(
        self,
        variant: &'a CompiledVariant,
        kind: Stage,
    ) -> Result<StageProgram<'a>> {
        self.stage_program(variant,kind,false)
    }

    pub(crate) fn stage_program(self,variant:&'a CompiledVariant,kind:Stage,pull:bool)->Result<StageProgram<'a>>{
        let stage = variant
            .stages
            .iter()
            .find(|stage| stage.kind == kind && (stage.entry==crate::fileloader::shader_v2::CLUSTER_ENTRY)==pull)
            .ok_or_else(|| {
                Error(format!(
                    "shader pass '{}' (role '{}') has no {kind:?} stage",
                    variant.pass, variant.role
                ))
            })?;
        let blob = self
            .library
            .blobs
            .get(stage.blob_index as usize)
            .ok_or_else(|| Error(format!("missing stage blob index {}", stage.blob_index)))?;
        let source = match &blob.payload {
            StageBlobPayload::Wgsl(text) => gpu::ShaderSource::Wgsl(text),
            StageBlobPayload::Dxil(bytes) if self.native_artifacts => unsafe {
                gpu::ShaderSource::dxil(bytes)
            },
            StageBlobPayload::Spirv(words) if self.native_artifacts => unsafe {
                gpu::ShaderSource::spirv(words)
            },
            _ => {
                return Err(Error(
                    "native shader artifact outside embedded shader library".into(),
                ));
            }
        };
        Ok(StageProgram {
            blob_hash: blob.hash,
            source,
            stage,
            constants: stage
                .constants
                .iter()
                .map(|(name, value)| (name.as_str(), *value))
                .collect(),
        })
    }
}

pub(crate) struct StageProgram<'a> {
    blob_hash: [u8; 32],
    source: gpu::ShaderSource<'a>,
    stage: &'a CompiledStageRef,
    constants: Vec<(&'a str, f64)>,
}

impl<'a> StageProgram<'a> {
    pub(crate) fn module_key(&self, workgroup_size: [u32; 3]) -> ([u8; 32], String, [u32; 3]) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = workgroup_size;
            (self.blob_hash, String::new(), [0; 3])
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            (self.blob_hash, self.stage.entry.clone(), workgroup_size)
        }
    }

    pub(crate) fn create_module(
        &self,
        device: &dyn gpu::Device,
        label: &str,
        workgroup_size: [u32; 3],
    ) -> Result<gpu::ShaderModule> {
        device.create_shader_module(&gpu::ShaderModuleDesc {
            label,
            source: self.source,
            entry: &self.stage.entry,
            workgroup_size,
        })
    }

    pub(crate) fn as_gpu<'m>(&'m self, module: &'m gpu::ShaderModule) -> gpu::ShaderStage<'m> {
        gpu::ShaderStage {
            module,
            entry: &self.stage.entry,
            constants: &self.constants,
        }
    }
}
